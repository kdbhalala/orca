use std::collections::BTreeMap;
use std::io::{Read, Write};
use std::path::PathBuf;
use std::sync::{Arc, Mutex};

use portable_pty::{ChildKiller, CommandBuilder, MasterPty, PtySize, native_pty_system};
use tokio::sync::{mpsc, watch};

/// Max bytes per output chunk.
const READ_CHUNK: usize = 64 * 1024;
/// Output channel depth: 64 x 64 KiB = 4 MiB worst case, then the reader blocks
/// and the kernel PTY buffer applies backpressure to the child.
const OUTPUT_QUEUE_CHUNKS: usize = 64;
/// Input queue depth; `write` awaits when the child stops reading.
const INPUT_QUEUE_CHUNKS: usize = 256;

#[derive(Debug, thiserror::Error)]
pub enum PtyError {
    #[error("failed to open pty: {0}")]
    Open(String),
    #[error("failed to spawn `{shell}`: {reason}")]
    Spawn { shell: String, reason: String },
    #[error("pty is closed")]
    Closed,
    #[error("resize failed: {0}")]
    Resize(String),
}

#[derive(Debug, Clone)]
pub struct PtyOptions {
    pub shell_path: String,
    pub shell_args: Vec<String>,
    pub cwd: PathBuf,
    pub env: BTreeMap<String, String>,
    pub cols: u16,
    pub rows: u16,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PtyExit {
    pub code: u32,
}

/// Read side: bounded stream of output chunks. Ends (`None`) after the child exits and output drains.
pub struct PtyOutput {
    rx: mpsc::Receiver<Vec<u8>>,
}

impl PtyOutput {
    pub async fn recv(&mut self) -> Option<Vec<u8>> {
        self.rx.recv().await
    }
}

/// Control side. Cheap to clone via `Arc`.
pub struct PtySession {
    write_lock: tokio::sync::Mutex<()>,
    input: mpsc::Sender<Vec<u8>>,
    master: Mutex<Box<dyn MasterPty + Send>>,
    killer: Mutex<Box<dyn ChildKiller + Send + Sync>>,
    exit: watch::Receiver<Option<PtyExit>>,
    pid: Option<u32>,
}

impl PtySession {
    pub fn pid(&self) -> Option<u32> {
        self.pid
    }

    /// Queue input. Awaits (backpressure) when the child is not consuming.
    pub async fn write(&self, data: Vec<u8>) -> Result<(), PtyError> {
        let _guard = self.write_lock.lock().await;
        for chunk in data.chunks(READ_CHUNK) {
            self.input
                .send(chunk.to_vec())
                .await
                .map_err(|_| PtyError::Closed)?;
        }
        Ok(())
    }

    pub async fn resize_async(self: &Arc<Self>, cols: u16, rows: u16) -> Result<(), PtyError> {
        let session = Arc::clone(self);
        tokio::task::spawn_blocking(move || session.resize(cols, rows))
            .await
            .map_err(|_| PtyError::Closed)?
    }

    pub async fn kill_async(self: &Arc<Self>) -> Result<(), PtyError> {
        let session = Arc::clone(self);
        tokio::task::spawn_blocking(move || session.kill())
            .await
            .map_err(|_| PtyError::Closed)?
    }

    pub fn resize(&self, cols: u16, rows: u16) -> Result<(), PtyError> {
        let master = self.master.lock().map_err(|_| PtyError::Closed)?;
        master
            .resize(PtySize {
                rows,
                cols,
                pixel_width: 0,
                pixel_height: 0,
            })
            .map_err(|e| PtyError::Resize(e.to_string()))
    }

    pub fn kill(&self) -> Result<(), PtyError> {
        if self.exit.borrow().is_some() {
            return Ok(());
        }
        let mut killer = self.killer.lock().map_err(|_| PtyError::Closed)?;
        killer.kill().map_err(|_| PtyError::Closed)
    }

    /// Resolves when the child has exited.
    pub async fn wait_exit(&self) -> PtyExit {
        let mut rx = self.exit.clone();
        loop {
            if let Some(exit) = *rx.borrow_and_update() {
                return exit;
            }
            if rx.changed().await.is_err() {
                return PtyExit { code: 1 };
            }
        }
    }
}

pub async fn spawn_async(opts: PtyOptions) -> Result<(Arc<PtySession>, PtyOutput), PtyError> {
    tokio::task::spawn_blocking(move || spawn(&opts))
        .await
        .map_err(|_| PtyError::Closed)?
}

/// Spawn `opts` in a new PTY. Requires a tokio runtime only for the returned channels.
pub fn spawn(opts: &PtyOptions) -> Result<(Arc<PtySession>, PtyOutput), PtyError> {
    if !opts.cwd.is_dir() {
        return Err(PtyError::Spawn {
            shell: opts.shell_path.clone(),
            reason: format!("invalid working directory {}", opts.cwd.display()),
        });
    }
    let pair = native_pty_system()
        .openpty(PtySize {
            rows: opts.rows,
            cols: opts.cols,
            pixel_width: 0,
            pixel_height: 0,
        })
        .map_err(|e| PtyError::Open(e.to_string()))?;

    let mut cmd = CommandBuilder::new(&opts.shell_path);
    cmd.args(&opts.shell_args);
    cmd.cwd(&opts.cwd);
    cmd.env_clear();
    for (k, v) in &opts.env {
        cmd.env(k, v);
    }
    let mut reader = pair
        .master
        .try_clone_reader()
        .map_err(|e| PtyError::Open(e.to_string()))?;
    let mut writer = pair
        .master
        .take_writer()
        .map_err(|e| PtyError::Open(e.to_string()))?;

    let mut child = pair.slave.spawn_command(cmd).map_err(|e| PtyError::Spawn {
        shell: opts.shell_path.clone(),
        reason: e.to_string(),
    })?;
    // Drop our slave handle so EOF is observed once the child exits.
    drop(pair.slave);

    let pid = child.process_id();
    let killer = child.clone_killer();
    let (out_tx, out_rx) = mpsc::channel::<Vec<u8>>(OUTPUT_QUEUE_CHUNKS);
    let (in_tx, mut in_rx) = mpsc::channel::<Vec<u8>>(INPUT_QUEUE_CHUNKS);
    let (exit_tx, exit_rx) = watch::channel(None);

    std::thread::Builder::new()
        .name("orca-pty-read".into())
        .spawn(move || {
            let mut buf = vec![0u8; READ_CHUNK];
            loop {
                match reader.read(&mut buf) {
                    Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
                    Ok(0) | Err(_) => break,
                    Ok(n) => {
                        if out_tx.blocking_send(buf[..n].to_vec()).is_err() {
                            break;
                        }
                    }
                }
            }
        })
        .map_err(|e| PtyError::Open(e.to_string()))?;

    std::thread::Builder::new()
        .name("orca-pty-write".into())
        .spawn(move || {
            while let Some(chunk) = in_rx.blocking_recv() {
                if writer
                    .write_all(&chunk)
                    .and_then(|()| writer.flush())
                    .is_err()
                {
                    break;
                }
            }
        })
        .map_err(|e| PtyError::Open(e.to_string()))?;

    std::thread::Builder::new()
        .name("orca-pty-wait".into())
        .spawn(move || {
            let code = child.wait().map(|s| s.exit_code()).unwrap_or(1);
            let _ = exit_tx.send(Some(PtyExit { code }));
        })
        .map_err(|e| PtyError::Open(e.to_string()))?;

    let session = Arc::new(PtySession {
        write_lock: tokio::sync::Mutex::new(()),
        input: in_tx,
        master: Mutex::new(pair.master),
        killer: Mutex::new(killer),
        exit: exit_rx,
        pid,
    });
    Ok((session, PtyOutput { rx: out_rx }))
}
