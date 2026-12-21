//! Crash-safe atomic snapshot writer and durable file helpers.
//!
//! Ports `src/main/persistence/atomic-snapshot-writer.ts` and
//! `src/main/filesystem/durable-file-write.ts`. Writes to a sibling temp file,
//! calls `sync_all()`, closes the handle, renames over the target (with retry on Windows
//! transient sharing errors), and best-effort fsyncs the containing directory on POSIX.

use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use tokio::sync::Notify;
use uuid::Uuid;

use crate::error::{Error, Result};
use crate::paths::profile_state_authority_marker_path;

pub const DEFAULT_STALE_TEMP_AGE: Duration = Duration::from_secs(24 * 60 * 60);

#[derive(Debug, Clone, Default)]
pub struct AtomicSnapshotWriterOptions {
    /// POSIX file mode for created temp files (e.g. `Some(0o600)`). Ignored on Windows.
    pub file_mode: Option<u32>,
    /// POSIX directory mode applied best-effort when creating parent dirs. Ignored on Windows.
    pub directory_mode: Option<u32>,
    /// Skip writing when serialized bytes equal the last committed payload.
    pub skip_unchanged: bool,
}

/// Builds `<finalPath>.<pid>.<epochMs>.<randHex>[.owner-<owner>].tmp` matching TS `durableWriteTempPath`.
pub fn durable_write_temp_path(final_path: &Path, owner: Option<&str>) -> PathBuf {
    let pid = std::process::id();
    let now_ms = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis();
    let rand_hex = Uuid::new_v4().simple().to_string();
    let short_hex = &rand_hex[..13];
    let mut name = final_path.as_os_str().to_owned();
    name.push(format!(".{pid}.{now_ms}.{short_hex}"));
    if let Some(owner) = owner {
        name.push(format!(".owner-{owner}"));
    }
    name.push(".tmp");
    PathBuf::from(name)
}

/// Durably writes `bytes` to `final_path` via `tmp_path` + `sync_all()` + rename + dir fsync.
/// Removes `tmp_path` on every failure path before rename succeeds.
pub fn write_file_durable_sync(
    tmp_path: &Path,
    final_path: &Path,
    bytes: &[u8],
    file_mode: Option<u32>,
) -> Result<()> {
    let mut renamed = false;
    let res = (|| -> Result<()> {
        let mut opts = std::fs::OpenOptions::new();
        opts.write(true).create(true).truncate(true);
        #[cfg(unix)]
        if let Some(mode) = file_mode {
            std::os::unix::fs::OpenOptionsExt::mode(&mut opts, mode);
        }
        #[cfg(not(unix))]
        let _ = file_mode;

        let mut file = opts.open(tmp_path)?;
        file.write_all(bytes)?;
        file.sync_all()?;
        drop(file);

        rename_with_windows_retry(tmp_path, final_path, || true)?;
        renamed = true;
        if let Some(parent) = final_path.parent() {
            best_effort_sync_dir(parent);
        }
        Ok(())
    })();
    if !renamed {
        let _ = std::fs::remove_file(tmp_path);
    }
    res
}

/// Async wrapper running durable temp + fsync + rename on `spawn_blocking`.
pub async fn write_file_durable(
    tmp_path: PathBuf,
    final_path: PathBuf,
    bytes: Vec<u8>,
    file_mode: Option<u32>,
) -> Result<()> {
    tokio::task::spawn_blocking(move || {
        write_file_durable_sync(&tmp_path, &final_path, &bytes, file_mode)
    })
    .await
    .map_err(|_| Error::Closed)?
}

/// Writes `profile-state.db.authority` (`"sqlite\n"`) durably if it does not already exist.
pub fn ensure_profile_state_authority_marker(db_path: &Path) -> Result<()> {
    let marker = profile_state_authority_marker_path(db_path);
    if marker.symlink_metadata().is_ok() {
        return Ok(());
    }
    if let Some(parent) = marker.parent() {
        prepare_directory(parent, Some(0o700))?;
    }
    let tmp = durable_write_temp_path(&marker, None);
    write_file_durable_sync(&tmp, &marker, b"sqlite\n", Some(0o600))
}

/// Removes abandoned temp files matching `durable_write_temp_path`'s naming scheme.
/// Protects same-PID files unless `retired_owner` is specified.
pub fn remove_stale_temp_files(
    final_path: &Path,
    minimum_age: Option<Duration>,
    retired_owner: Option<&str>,
) -> usize {
    let (Some(dir), Some(base)) = (final_path.parent(), final_path.file_name()) else {
        return 0;
    };
    let prefix = format!("{}.", base.to_string_lossy());
    let own_prefix = format!("{prefix}{}.", std::process::id());
    let retired_suffix = retired_owner.map(|o| format!(".owner-{o}.tmp"));
    let Ok(entries) = std::fs::read_dir(dir) else {
        return 0;
    };
    let now = SystemTime::now();
    let mut removed = 0;
    for entry in entries.flatten() {
        let name = entry.file_name().to_string_lossy().into_owned();
        if !name.starts_with(&prefix) || !name.ends_with(".tmp") {
            continue;
        }
        let matches = match &retired_suffix {
            None => !name.starts_with(&own_prefix),
            Some(suffix) => name.starts_with(&own_prefix) && name.ends_with(suffix),
        };
        if !matches {
            continue;
        }
        let path = entry.path();
        if let Some(min_age) = minimum_age {
            let Ok(meta) = std::fs::metadata(&path) else {
                continue;
            };
            let Ok(modified) = meta.modified() else {
                continue;
            };
            let Ok(age) = now.duration_since(modified) else {
                continue;
            };
            if age < min_age {
                continue;
            }
        }
        if std::fs::remove_file(&path).is_ok() {
            removed += 1;
        }
    }
    removed
}

pub(crate) fn prepare_directory(dir: &Path, mode: Option<u32>) -> Result<()> {
    if !dir.as_os_str().is_empty() {
        std::fs::create_dir_all(dir)?;
        #[cfg(unix)]
        if let Some(mode) = mode {
            use std::os::unix::fs::PermissionsExt;
            let _ = std::fs::set_permissions(dir, std::fs::Permissions::from_mode(mode));
        }
        #[cfg(not(unix))]
        let _ = mode;
    }
    Ok(())
}

/// Best-effort directory fsync so rename metadata survives power loss on POSIX.
pub(crate) fn best_effort_sync_dir(dir: &Path) {
    #[cfg(unix)]
    {
        if let Ok(file) = std::fs::File::open(dir) {
            let _ = file.sync_all();
        }
    }
    #[cfg(not(unix))]
    let _ = dir;
}

/// Rename with bounded retry for Windows transient sharing/access errors.
pub(crate) fn rename_with_windows_retry<F>(from: &Path, to: &Path, should_continue: F) -> Result<()>
where
    F: Fn() -> bool,
{
    #[cfg(windows)]
    {
        const MAX_ATTEMPTS: usize = 8;
        let mut delay_ms = 10_u64;
        for attempt in 0..MAX_ATTEMPTS {
            if !should_continue() {
                return Err(Error::Closed);
            }
            match std::fs::rename(from, to) {
                Ok(()) => return Ok(()),
                Err(err) if attempt + 1 < MAX_ATTEMPTS && is_windows_retryable(&err) => {
                    std::thread::sleep(Duration::from_millis(delay_ms));
                    delay_ms = (delay_ms * 2).min(250);
                }
                Err(err) => return Err(Error::Io(err)),
            }
        }
        Err(Error::Io(std::io::Error::other("rename retries exhausted")))
    }
    #[cfg(not(windows))]
    {
        if !should_continue() {
            return Err(Error::Closed);
        }
        std::fs::rename(from, to)?;
        Ok(())
    }
}

#[cfg(windows)]
fn is_windows_retryable(err: &std::io::Error) -> bool {
    // ERROR_ACCESS_DENIED (5), ERROR_SHARING_VIOLATION (32), ERROR_LOCK_VIOLATION (33)
    matches!(err.raw_os_error(), Some(5 | 32 | 33))
}

struct QueuedWrite {
    generation: u64,
    payload: Vec<u8>,
}

struct WriterState {
    write_generation: u64,
    last_committed_generation: u64,
    last_committed_content: Option<Vec<u8>>,
    closed: bool,
    draining: bool,
    queued: Option<QueuedWrite>,
    in_flight_tmp: Option<PathBuf>,
}

/// Coalesces async temp/fsync/rename writes; synchronous quit writes can supersede pending ones.
#[derive(Clone)]
pub struct AtomicSnapshotWriter {
    path: PathBuf,
    options: AtomicSnapshotWriterOptions,
    state: Arc<Mutex<WriterState>>,
    idle_notify: Arc<Notify>,
}

impl AtomicSnapshotWriter {
    pub fn new(path: impl Into<PathBuf>, options: AtomicSnapshotWriterOptions) -> Self {
        let path = path.into();
        let _ = remove_stale_temp_files(&path, Some(DEFAULT_STALE_TEMP_AGE), None);
        Self {
            path,
            options,
            state: Arc::new(Mutex::new(WriterState {
                write_generation: 0,
                last_committed_generation: 0,
                last_committed_content: None,
                closed: false,
                draining: false,
                queued: None,
                in_flight_tmp: None,
            })),
            idle_notify: Arc::new(Notify::new()),
        }
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    pub fn prime_committed_content(&self, content: Option<Vec<u8>>) {
        let mut st = lock(&self.state);
        st.last_committed_content = content;
    }

    /// Prevent further async writes and drop queued payloads; `write_sync` remains allowed.
    pub fn close(&self) {
        let mut st = lock(&self.state);
        st.closed = true;
        st.queued = None;
    }

    /// Schedules an async durable write, coalescing over any unstarted pending payload.
    pub async fn write<F>(&self, serialize: F) -> Result<()>
    where
        F: FnOnce() -> String,
    {
        let payload = serialize().into_bytes();
        self.write_bytes(payload).await
    }

    pub async fn write_bytes(&self, payload: Vec<u8>) -> Result<()> {
        let should_spawn = {
            let mut st = lock(&self.state);
            if st.closed {
                return Ok(());
            }
            st.write_generation += 1;
            let generation = st.write_generation;
            st.queued = Some(QueuedWrite {
                generation,
                payload,
            });
            if st.draining {
                false
            } else {
                st.draining = true;
                true
            }
        };
        if !should_spawn {
            self.wait_for_pending_write().await;
            return Ok(());
        }
        let result = self.drain_writes().await;
        self.idle_notify.notify_waiters();
        result
    }

    /// Waits for any in-progress async drain to finish.
    pub async fn wait_for_pending_write(&self) {
        loop {
            let notified = self.idle_notify.notified();
            if !lock(&self.state).draining {
                return;
            }
            notified.await;
        }
    }

    /// Synchronously writes and fsyncs, superseding any older pending async write.
    pub fn write_sync<F>(&self, serialize: F) -> Result<()>
    where
        F: FnOnce() -> String,
    {
        let payload = serialize().into_bytes();
        self.write_bytes_sync(&payload)
    }

    pub fn write_bytes_sync(&self, payload: &[u8]) -> Result<()> {
        let (generation, stale_tmp, unchanged) = {
            let mut st = lock(&self.state);
            st.write_generation += 1;
            let generation = st.write_generation;
            let stale_tmp = st.in_flight_tmp.take();
            let unchanged = self.options.skip_unchanged
                && st.last_committed_content.as_deref() == Some(payload);
            if unchanged && generation > st.last_committed_generation {
                st.last_committed_generation = generation;
            }
            (generation, stale_tmp, unchanged)
        };
        if let Some(parent) = self.path.parent() {
            prepare_directory(parent, self.options.directory_mode)?;
        }
        if let Some(tmp) = stale_tmp {
            match std::fs::remove_file(&tmp) {
                Ok(()) => {}
                Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
                    // Rename may have completed before the async task updated last_committed_content.
                    lock(&self.state).last_committed_content = None;
                }
                Err(err) => return Err(Error::Io(err)),
            }
        }
        if unchanged {
            return Ok(());
        }
        let tmp = durable_write_temp_path(&self.path, None);
        write_file_durable_sync(&tmp, &self.path, payload, self.options.file_mode)?;
        let mut st = lock(&self.state);
        if generation > st.last_committed_generation {
            st.last_committed_generation = generation;
            st.last_committed_content = Some(payload.to_vec());
        }
        Ok(())
    }

    async fn drain_writes(&self) -> Result<()> {
        let mut first_error: Option<Error> = None;
        loop {
            let next = {
                let mut st = lock(&self.state);
                if st.closed {
                    st.draining = false;
                    break;
                }
                match st.queued.take() {
                    Some(item) => item,
                    None => {
                        st.draining = false;
                        break;
                    }
                }
            };
            if let Err(err) = self.write_one_async(next.generation, next.payload).await {
                if first_error.is_none() {
                    first_error = Some(err);
                }
                if lock(&self.state).queued.is_none() {
                    lock(&self.state).draining = false;
                    break;
                }
            }
        }
        match first_error {
            Some(err) => Err(err),
            None => Ok(()),
        }
    }

    async fn write_one_async(&self, generation: u64, payload: Vec<u8>) -> Result<()> {
        {
            let st = lock(&self.state);
            if st.closed || st.last_committed_generation >= generation {
                return Ok(());
            }
            if self.options.skip_unchanged
                && st.last_committed_content.as_deref() == Some(payload.as_slice())
            {
                return Ok(());
            }
        }
        let path = self.path.clone();
        let options = self.options.clone();
        let state = self.state.clone();
        let tmp = durable_write_temp_path(&path, None);
        tokio::task::spawn_blocking(move || {
            if let Some(parent) = path.parent() {
                prepare_directory(parent, options.directory_mode)?;
            }
            {
                let st = lock(&state);
                if st.closed || st.last_committed_generation >= generation {
                    return Ok(());
                }
            }
            let mut renamed = false;
            let res = (|| -> Result<()> {
                let mut opts = std::fs::OpenOptions::new();
                opts.write(true).create(true).truncate(true);
                #[cfg(unix)]
                if let Some(mode) = options.file_mode {
                    std::os::unix::fs::OpenOptionsExt::mode(&mut opts, mode);
                }
                let mut file = opts.open(&tmp)?;
                file.write_all(&payload)?;
                file.sync_all()?;
                drop(file);

                lock(&state).in_flight_tmp = Some(tmp.clone());
                let state_check = state.clone();
                let rename_res = rename_with_windows_retry(&tmp, &path, || {
                    let st = lock(&state_check);
                    !st.closed && st.last_committed_generation < generation
                });
                {
                    let mut st = lock(&state);
                    if st.in_flight_tmp.as_deref() == Some(tmp.as_path()) {
                        st.in_flight_tmp = None;
                    }
                    match rename_res {
                        Ok(()) => {
                            renamed = true;
                            if generation > st.last_committed_generation {
                                st.last_committed_generation = generation;
                                st.last_committed_content = Some(payload);
                            }
                        }
                        Err(Error::Closed) => return Ok(()),
                        Err(Error::Io(err))
                            if err.kind() == std::io::ErrorKind::NotFound
                                && st.last_committed_generation >= generation =>
                        {
                            return Ok(());
                        }
                        Err(err) => return Err(err),
                    }
                }
                if let Some(parent) = path.parent() {
                    best_effort_sync_dir(parent);
                }
                Ok(())
            })();
            if !renamed {
                let _ = std::fs::remove_file(&tmp);
            }
            res
        })
        .await
        .map_err(|_| Error::Closed)?
    }
}

fn lock<T>(mutex: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}
