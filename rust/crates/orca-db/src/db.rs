use std::panic::{AssertUnwindSafe, catch_unwind};
use std::path::{Path, PathBuf};

use std::sync::{Arc, Mutex, PoisonError};
use std::thread::JoinHandle;

use rusqlite::{Connection, TransactionBehavior};
use tokio::sync::{Semaphore, mpsc, oneshot};

use crate::config::{DbConfig, open_reader, open_writer};
use crate::error::{Error, Result};
use crate::harden::{create_private_file, harden_database_files};
use crate::write_floor::{Migration, SchemaAccess, migrate_schema};

type Job = Box<dyn FnOnce(&mut Connection, &mut bool) + Send>;
type Readers = Arc<Mutex<Vec<Connection>>>;

/// One database file: a dedicated writer thread fed by a bounded queue, and a small pool of
/// read-only connections. Every SQLite call runs on the writer thread or inside `spawn_blocking`,
/// never on a caller's async task. Cloning shares the same connections.
#[derive(Clone)]
pub struct Db {
    inner: Arc<Inner>,
}

struct Inner {
    path: PathBuf,
    queue: Mutex<Option<mpsc::Sender<Job>>>,
    writer: Mutex<Option<JoinHandle<()>>>,
    readers: Readers,
    reader_slots: Arc<Semaphore>,
}

impl Db {
    /// Creates the file as 0o600 when missing, opens the writer and the read pool, hardens files.
    pub async fn open(path: impl Into<PathBuf>, config: DbConfig) -> Result<Self> {
        config.validate()?;
        let path = path.into();
        let (queue, rx) = mpsc::channel::<Job>(config.write_queue);
        let (ready_tx, ready_rx) = oneshot::channel();
        let writer_path = path.clone();
        let slots = config.readers;
        let writer = std::thread::Builder::new()
            .name("orca-db-writer".into())
            .spawn(move || {
                let open = || -> Result<(Connection, Readers)> {
                    create_private_file(&writer_path)?;
                    let conn = open_writer(&writer_path, &config)?;
                    let readers = (0..slots)
                        .map(|_| open_reader(&writer_path, &config))
                        .collect::<Result<Vec<_>>>()?;
                    harden_database_files(&writer_path);
                    Ok((conn, Arc::new(Mutex::new(readers))))
                };
                match open() {
                    Ok((conn, readers)) => {
                        let _ = ready_tx.send(Ok(readers.clone()));
                        writer_loop(conn, rx, readers);
                    }
                    Err(error) => {
                        let _ = ready_tx.send(Err(error));
                    }
                }
            })?;
        let readers = ready_rx.await.map_err(|_| Error::Closed)??;
        Ok(Self {
            inner: Arc::new(Inner {
                path,
                queue: Mutex::new(Some(queue)),
                writer: Mutex::new(Some(writer)),
                reader_slots: Arc::new(Semaphore::new(slots)),
                readers,
            }),
        })
    }

    pub fn path(&self) -> &Path {
        &self.inner.path
    }

    /// Runs `job` on the writer thread. Waits (asynchronously) when the queue is full. Refused
    /// once `migrate` found a newer schema this build must not write.
    pub async fn write<T, F>(&self, job: F) -> Result<T>
    where
        T: Send + 'static,
        F: FnOnce(&mut Connection) -> Result<T> + Send + 'static,
    {
        self.submit(move |conn, read_only| {
            if *read_only {
                return Err(Error::SchemaReadOnly);
            }
            job(conn)
        })
        .await
    }

    /// `write` inside one `BEGIN IMMEDIATE` transaction: committed on `Ok`, rolled back on `Err`.
    pub async fn write_tx<T, F>(&self, job: F) -> Result<T>
    where
        T: Send + 'static,
        F: FnOnce(&rusqlite::Transaction<'_>) -> Result<T> + Send + 'static,
    {
        self.write(move |conn| {
            let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
            let value = job(&tx)?;
            tx.commit()?;
            Ok(value)
        })
        .await
    }

    /// Runs `job` on a pooled read-only connection inside `spawn_blocking`.
    pub async fn read<T, F>(&self, job: F) -> Result<T>
    where
        T: Send + 'static,
        F: FnOnce(&Connection) -> Result<T> + Send + 'static,
    {
        let permit = self
            .inner
            .reader_slots
            .clone()
            .acquire_owned()
            .await
            .map_err(|_| Error::Closed)?;
        let inner = self.inner.clone();
        tokio::task::spawn_blocking(move || {
            let conn = lock(&inner.readers).pop().ok_or(Error::Closed)?;
            let outcome = catch_unwind(AssertUnwindSafe(|| job(&conn)));
            let mut pool = lock(&inner.readers);
            if !inner.reader_slots.is_closed() {
                pool.push(conn);
            }
            drop(pool);
            drop(permit);
            outcome.unwrap_or(Err(Error::Panicked))
        })
        .await
        .map_err(|_| Error::Panicked)?
    }

    /// Applies pending migrations. A newer file below its write floor turns every later `write`
    /// into `Error::SchemaReadOnly`; reads keep working.
    pub async fn migrate(&self, migrations: &'static [Migration]) -> Result<SchemaAccess> {
        self.submit(move |conn, read_only| {
            *read_only = true;
            let access = migrate_schema(conn, migrations)?;
            *read_only = access == SchemaAccess::ReadOnly;
            Ok(access)
        })
        .await
    }

    /// `PRAGMA wal_checkpoint(<mode>)`: PASSIVE, FULL, RESTART or TRUNCATE.
    pub async fn checkpoint(&self, mode: CheckpointMode) -> Result<()> {
        let sql = format!("PRAGMA wal_checkpoint({})", mode.as_sql());
        self.submit(move |conn, _| {
            conn.query_row(&sql, [], |_| Ok(()))?;
            Ok(())
        })
        .await
    }

    /// Releases cached pages back to the OS on the writer and every idle reader.
    pub async fn shrink_memory(&self) -> Result<()> {
        self.submit(|conn, _| Ok(conn.execute_batch("PRAGMA shrink_memory")?))
            .await?;
        let inner = self.inner.clone();
        tokio::task::spawn_blocking(move || {
            for conn in lock(&inner.readers).iter() {
                let _ = conn.execute_batch("PRAGMA shrink_memory");
            }
        })
        .await
        .map_err(|_| Error::Panicked)
    }

    /// Drains queued writes, checkpoints with TRUNCATE (no wait) and closes every connection.
    pub async fn close(self) -> Result<()> {
        let inner = self.inner;
        tokio::task::spawn_blocking(move || {
            inner.reader_slots.close();
            lock(&inner.queue).take();
            if let Some(writer) = lock(&inner.writer).take() {
                writer.join().map_err(|_| Error::Panicked)?;
            }
            lock(&inner.readers).clear();
            Ok(())
        })
        .await
        .map_err(|_| Error::Panicked)?
    }

    async fn submit<T, F>(&self, job: F) -> Result<T>
    where
        T: Send + 'static,
        F: FnOnce(&mut Connection, &mut bool) -> Result<T> + Send + 'static,
    {
        let queue = lock(&self.inner.queue).clone().ok_or(Error::Closed)?;
        let (reply, response) = oneshot::channel();
        let boxed: Job = Box::new(move |conn, read_only| {
            let outcome = catch_unwind(AssertUnwindSafe(|| job(conn, read_only)));
            let _ = reply.send(outcome.unwrap_or(Err(Error::Panicked)));
        });
        queue.send(boxed).await.map_err(|_| Error::Closed)?;
        response.await.map_err(|_| Error::Closed)?
    }
}

#[derive(Debug, Clone, Copy)]
pub enum CheckpointMode {
    Passive,
    Full,
    Restart,
    Truncate,
}

impl CheckpointMode {
    fn as_sql(self) -> &'static str {
        match self {
            Self::Passive => "PASSIVE",
            Self::Full => "FULL",
            Self::Restart => "RESTART",
            Self::Truncate => "TRUNCATE",
        }
    }
}

fn writer_loop(mut conn: Connection, mut rx: mpsc::Receiver<Job>, readers: Readers) {
    let mut read_only = false;
    // A plain thread, so blocking_recv is allowed here and never stalls an async task.
    while let Some(job) = rx.blocking_recv() {
        job(&mut conn, &mut read_only);
    }
    lock(&readers).clear();
    // Readers would degrade TRUNCATE to partial rather than stall close (sync-database.ts:216).
    let _ = conn.busy_timeout(std::time::Duration::ZERO);
    let _ = conn.query_row("PRAGMA wal_checkpoint(TRUNCATE)", [], |_| Ok(()));
}

/// The data stays valid after a panic in a job: `catch_unwind` already isolates jobs.
fn lock<T>(mutex: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}
