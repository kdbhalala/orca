use std::collections::BTreeMap;
use std::io::{Read, Write};
use std::path::PathBuf;
use std::sync::atomic::{AtomicU8, Ordering};
use std::sync::{Arc, Condvar, Mutex};

use portable_pty::{ChildKiller, CommandBuilder, MasterPty, PtySize, native_pty_system};
use tokio::sync::{Notify, mpsc, watch};

/// Max bytes per read/write syscall chunk.
const READ_CHUNK: usize = 64 * 1024;
/// Output buffer cap: 4 MiB worst case, then the reader blocks and the kernel PTY
/// buffer applies backpressure to the child.
const MAX_OUTPUT_BUFFER_BYTES: usize = 4 * 1024 * 1024;
/// Input queue depth; `write` awaits when the child stops reading.
const INPUT_QUEUE_CHUNKS: usize = 256;

struct OutputBufferState {
    buf: Vec<u8>,
    closed: bool,
    dropped: bool,
}

/// Shared coalescing output buffer between the blocking PTY reader thread and async consumers.
/// Eliminates per-read heap allocations and coalesces tiny reads (e.g. macOS 15-byte PTY reads)
/// while waking idle consumers immediately on the first byte.
struct OutputBuffer {
    state: Mutex<OutputBufferState>,
    space_available: Condvar,
    data_available: Notify,
}

impl OutputBuffer {
    fn new() -> Self {
        Self {
            state: Mutex::new(OutputBufferState {
                buf: Vec::with_capacity(READ_CHUNK),
                closed: false,
                dropped: false,
            }),
            space_available: Condvar::new(),
            data_available: Notify::new(),
        }
    }

    /// Push bytes from the blocking reader thread. Returns `false` if consumer dropped.
    fn push(&self, data: &[u8]) -> bool {
        let notify = {
            let mut guard = self.state.lock().unwrap_or_else(|e| e.into_inner());
            while guard.buf.len() >= MAX_OUTPUT_BUFFER_BYTES && !guard.dropped {
                guard = self
                    .space_available
                    .wait(guard)
                    .unwrap_or_else(|e| e.into_inner());
            }
            if guard.dropped {
                return false;
            }
            let was_empty = guard.buf.is_empty();
            guard.buf.extend_from_slice(data);
            was_empty
        };
        if notify {
            self.data_available.notify_one();
        }
        true
    }

    fn close(&self) {
        {
            let mut guard = self.state.lock().unwrap_or_else(|e| e.into_inner());
            guard.closed = true;
        }
        self.data_available.notify_one();
    }

    fn drop_consumer(&self) {
        {
            let mut guard = self.state.lock().unwrap_or_else(|e| e.into_inner());
            guard.dropped = true;
            guard.buf.clear();
        }
        self.space_available.notify_all();
    }

    fn take_into(&self, dst: &mut Vec<u8>) -> Option<bool> {
        let mut guard = self.state.lock().unwrap_or_else(|e| e.into_inner());
        if !guard.buf.is_empty() {
            let was_full = guard.buf.len() >= MAX_OUTPUT_BUFFER_BYTES;
            dst.clear();
            std::mem::swap(&mut guard.buf, dst);
            drop(guard);
            if was_full {
                self.space_available.notify_all();
            }
            return Some(true);
        }
        if guard.closed {
            return Some(false);
        }
        None
    }
}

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

#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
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

/// Read side: bounded coalescing stream of output bytes. Ends (`None` / `false`) after the
/// child exits and output drains.
pub struct PtyOutput {
    shared: Arc<OutputBuffer>,
}

impl PtyOutput {
    pub async fn recv(&mut self) -> Option<Vec<u8>> {
        let mut out = Vec::with_capacity(READ_CHUNK);
        if self.recv_into(&mut out).await {
            Some(out)
        } else {
            None
        }
    }

    /// Swap coalesced output bytes into `dst`, reusing its allocation.
    /// Returns `false` after EOF once all buffered output has been delivered.
    pub async fn recv_into(&mut self, dst: &mut Vec<u8>) -> bool {
        loop {
            let notified = self.shared.data_available.notified();
            match self.shared.take_into(dst) {
                Some(has_data) => return has_data,
                None => notified.await,
            }
        }
    }
}

impl Drop for PtyOutput {
    fn drop(&mut self) {
        self.shared.drop_consumer();
    }
}

const STATE_RUNNING: u8 = 0;
const STATE_TERMINATING: u8 = 1;
const STATE_EXITED: u8 = 2;

struct Lifecycle {
    exited: bool,
}

/// Handle returned by [`PtySession::start_retire`] so callers (like app quit) can share
/// one bounded deadline across many terminals before escalating survivors to SIGKILL.
pub struct TerminatePlan {
    pid: u32,
    lifecycle: Arc<Mutex<Lifecycle>>,
    state: Arc<AtomicU8>,
    reap_guard: Arc<Mutex<()>>,
    exit: watch::Receiver<Option<PtyExit>>,
    #[cfg(unix)]
    recorded_descendants: Vec<orca_os::process::pty_retire::PosixProcRow>,
}

impl TerminatePlan {
    /// Blocks until the root exits or `deadline` expires (shared across terminals on quit).
    pub fn wait_until(&self, deadline: std::time::Instant) -> bool {
        let mut rx = self.exit.clone();
        loop {
            if rx.borrow_and_update().is_some()
                || self.state.load(Ordering::Acquire) == STATE_EXITED
            {
                return true;
            }
            if std::time::Instant::now() >= deadline {
                return false;
            }
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
    }

    /// Escalates a still-live root and matching non-preserved descendants to SIGKILL.
    /// Re-checks `!exited` under the reap guard so a recycled PID is never signalled.
    pub fn escalate_if_alive(&self) {
        if self.state.load(Ordering::Acquire) == STATE_EXITED {
            return;
        }
        let _reap = self.reap_guard.lock().unwrap_or_else(|e| e.into_inner());
        if self.lifecycle.lock().map(|l| l.exited).unwrap_or(true) {
            return;
        }
        #[cfg(unix)]
        orca_os::process::pty_retire::force_kill_posix_pty_survivors_locked(
            self.pid,
            &self.recorded_descendants,
        );
        #[cfg(windows)]
        orca_os::process::kill_process_tree(self.pid);
    }
}

/// Retires many PTY sessions concurrently using ONE snapshot `ps` read and ONE verification read
/// inside a single shared deadline.
pub fn retire_many(items: &[(Arc<PtySession>, bool)], grace: std::time::Duration) {
    if items.is_empty() {
        return;
    }
    let deadline = std::time::Instant::now() + grace;
    let mut guards = Vec::new();
    let mut active: Vec<(&Arc<PtySession>, u32, bool)> = Vec::new();
    for (pty, preserve_bg) in items {
        let Some(pid) = pty.pid else {
            continue;
        };
        if !pty.try_claim_retire() {
            continue;
        }
        let guard = pty.reap_guard.lock().unwrap_or_else(|e| e.into_inner());
        if pty.lifecycle.lock().map(|l| l.exited).unwrap_or(true) {
            continue;
        }
        guards.push(guard);
        active.push((pty, pid, *preserve_bg));
    }
    if active.is_empty() {
        return;
    }
    #[cfg(unix)]
    let recorded_all: Vec<Vec<orca_os::process::pty_retire::PosixProcRow>> = {
        let roots: Vec<(u32, bool)> = active.iter().map(|&(_, pid, p)| (pid, p)).collect();
        orca_os::process::pty_retire::retire_posix_roots_batch(&roots)
    };
    #[cfg(windows)]
    {
        for &(pty, pid, _) in &active {
            orca_os::process::kill_process_tree(pid);
            if let Ok(mut killer) = pty.killer.lock() {
                let _ = killer.kill();
            }
        }
    }
    // Release reap guards before waiting so wait threads can reap exited shells.
    drop(guards);
    let mut plans = Vec::with_capacity(active.len());
    for (idx, &(pty, pid, _)) in active.iter().enumerate() {
        plans.push(TerminatePlan {
            pid,
            lifecycle: Arc::clone(&pty.lifecycle),
            state: Arc::clone(&pty.state),
            reap_guard: Arc::clone(&pty.reap_guard),
            exit: pty.exit.clone(),
            #[cfg(unix)]
            recorded_descendants: recorded_all.get(idx).cloned().unwrap_or_default(),
        });
    }
    for plan in &plans {
        let _ = plan.wait_until(deadline);
    }
    for plan in &plans {
        plan.escalate_if_alive();
    }
}

/// Control side. Cheap to clone via `Arc`.
pub struct PtySession {
    write_lock: tokio::sync::Mutex<()>,
    input: mpsc::Sender<Vec<u8>>,
    master: Mutex<Box<dyn MasterPty + Send>>,
    killer: Mutex<Box<dyn ChildKiller + Send + Sync>>,
    state: Arc<AtomicU8>,
    lifecycle: Arc<Mutex<Lifecycle>>,
    reap_guard: Arc<Mutex<()>>,
    exit: watch::Receiver<Option<PtyExit>>,
    pid: Option<u32>,
}

impl PtySession {
    pub fn pid(&self) -> Option<u32> {
        self.pid
    }

    pub fn has_exited(&self) -> bool {
        self.state.load(Ordering::Acquire) == STATE_EXITED
    }

    pub fn is_terminated(&self) -> bool {
        self.state.load(Ordering::Acquire) != STATE_RUNNING
    }

    /// Lock-free synchronous claim so callers can reserve retirement before spawning a thread,
    /// preventing `Drop` from racing or blocking the UI thread.
    pub fn try_claim_retire(&self) -> bool {
        self.state
            .compare_exchange(
                STATE_RUNNING,
                STATE_TERMINATING,
                Ordering::AcqRel,
                Ordering::Acquire,
            )
            .is_ok()
    }

    /// Releases a retirement claim if thread spawn failed before signalling began.
    pub fn release_retire_claim(&self) {
        let _ = self.state.compare_exchange(
            STATE_TERMINATING,
            STATE_RUNNING,
            Ordering::AcqRel,
            Ordering::Acquire,
        );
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

    /// Guarded termination: returns immediately without locking `reap_guard` once claimed or exited.
    pub fn kill(&self) -> Result<(), PtyError> {
        if !self.try_claim_retire() {
            return Ok(());
        }
        let _reap = self.reap_guard.lock().unwrap_or_else(|e| e.into_inner());
        if self.lifecycle.lock().map(|l| l.exited).unwrap_or(true) {
            return Ok(());
        }
        #[cfg(windows)]
        if let Some(pid) = self.pid {
            orca_os::process::kill_process_tree(pid);
        }
        let mut killer = self.killer.lock().map_err(|_| PtyError::Closed)?;
        killer.kill().map_err(|_| PtyError::Closed)
    }

    /// Runs retirement after `try_claim_retire()` already succeeded on the caller's thread.
    pub fn run_claimed_retire(&self, preserve_background_jobs: bool) -> Option<TerminatePlan> {
        let pid = self.pid?;
        let _reap = self.reap_guard.lock().unwrap_or_else(|e| e.into_inner());
        if self.lifecycle.lock().map(|l| l.exited).unwrap_or(true) {
            return None;
        }
        #[cfg(unix)]
        let recorded_descendants = orca_os::process::pty_retire::retire_posix_pty_root_locked(
            pid,
            preserve_background_jobs,
        )
        .map(|(_, sweep)| sweep)
        .unwrap_or_default();
        #[cfg(windows)]
        {
            let _ = preserve_background_jobs;
            orca_os::process::kill_process_tree(pid);
            if let Ok(mut killer) = self.killer.lock() {
                let _ = killer.kill();
            }
        }
        Some(TerminatePlan {
            pid,
            lifecycle: Arc::clone(&self.lifecycle),
            state: Arc::clone(&self.state),
            reap_guard: Arc::clone(&self.reap_guard),
            exit: self.exit.clone(),
            #[cfg(unix)]
            recorded_descendants,
        })
    }

    /// Starts Electron-compatible retirement (snapshot, verify identity, kill non-preserved jobs,
    /// SIGHUP root shell alone). Returns `None` if already exited or already retiring (idempotent).
    pub fn start_retire(&self, preserve_background_jobs: bool) -> Option<TerminatePlan> {
        if !self.try_claim_retire() {
            return None;
        }
        self.run_claimed_retire(preserve_background_jobs)
    }

    /// Graceful termination with a bounded wait before escalating survivors to SIGKILL.
    pub fn terminate_graceful(&self, preserve_background_jobs: bool, deadline: std::time::Instant) {
        if let Some(plan) = self.start_retire(preserve_background_jobs)
            && !plan.wait_until(deadline)
        {
            plan.escalate_if_alive();
        }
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
    let out_buf = Arc::new(OutputBuffer::new());
    let out_reader = Arc::clone(&out_buf);
    let out_eof = Arc::clone(&out_buf);
    let session = spawn_with_sink(
        opts,
        move |bytes| out_reader.push(bytes),
        move || out_eof.close(),
    )?;
    Ok((session, PtyOutput { shared: out_buf }))
}

/// Spawn `opts` in a new PTY and deliver output slices directly on the reader thread.
/// Eliminates the extra channel/thread hop when the caller drives a VT parser directly.
/// `on_data` returns `false` to stop reading and close the PTY reader loop.
pub fn spawn_with_sink(
    opts: &PtyOptions,
    mut on_data: impl FnMut(&[u8]) -> bool + Send + 'static,
    on_eof: impl FnOnce() + Send + 'static,
) -> Result<Arc<PtySession>, PtyError> {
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
    let state = Arc::new(AtomicU8::new(STATE_RUNNING));
    let lifecycle = Arc::new(Mutex::new(Lifecycle { exited: false }));
    let reap_guard = Arc::new(Mutex::new(()));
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
                        if !on_data(&buf[..n]) {
                            break;
                        }
                    }
                }
            }
            on_eof();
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

    let wait_state = Arc::clone(&state);
    let wait_lifecycle = Arc::clone(&lifecycle);
    let wait_reap_guard = Arc::clone(&reap_guard);
    std::thread::Builder::new()
        .name("orca-pty-wait".into())
        .spawn(move || {
            // `exited` may only be set once the root is gone, and before its PID can be reused.
            // Unix holds the PID as an unreaped zombie; elsewhere the open child handle does.
            #[cfg(unix)]
            let zombie = pid.is_some_and(orca_os::process::pty_retire::wait_no_reap);
            #[cfg(not(unix))]
            let zombie = false;
            // Without a zombie, block outside the guard so kill and retire still reach the child.
            let reaped = (!zombie).then(|| child.wait());
            let code = {
                let _reap = wait_reap_guard.lock().unwrap_or_else(|e| e.into_inner());
                wait_state.store(STATE_EXITED, Ordering::Release);
                if let Ok(mut lc) = wait_lifecycle.lock() {
                    lc.exited = true;
                }
                reaped
                    .unwrap_or_else(|| child.wait())
                    .map(|s| s.exit_code())
                    .unwrap_or(1)
            };
            let _ = exit_tx.send(Some(PtyExit { code }));
        })
        .map_err(|e| PtyError::Open(e.to_string()))?;

    Ok(Arc::new(PtySession {
        write_lock: tokio::sync::Mutex::new(()),
        input: in_tx,
        master: Mutex::new(pair.master),
        killer: Mutex::new(killer),
        state,
        lifecycle,
        reap_guard,
        exit: exit_rx,
        pid,
    }))
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use std::time::{Duration, Instant};

    fn test_env(home: &std::path::Path) -> BTreeMap<String, String> {
        let mut env = BTreeMap::new();
        env.insert("HOME".into(), home.display().to_string());
        env.insert("ZDOTDIR".into(), home.display().to_string());
        env.insert(
            "HISTFILE".into(),
            home.join(".zsh_history").display().to_string(),
        );
        env.insert("PATH".into(), "/usr/bin:/bin:/usr/sbin:/sbin".into());
        env.insert("TERM".into(), "xterm-256color".into());
        env
    }

    fn pid_alive(pid: u32) -> bool {
        // SAFETY: signal 0 only checks existence/permission without sending a signal.
        unsafe { libc::kill(pid as i32, 0) == 0 }
    }

    #[tokio::test]
    async fn terminate_after_exit_is_noop_and_second_retire_is_noop() {
        let dir = tempfile::tempdir().expect("tempdir");
        let opts = PtyOptions {
            shell_path: "/bin/sh".into(),
            shell_args: vec!["-c".into(), "exit 0".into()],
            cwd: dir.path().to_path_buf(),
            env: test_env(dir.path()),
            cols: 80,
            rows: 24,
        };
        let (session, _out) = spawn(&opts).expect("spawn");
        let _ = session.wait_exit().await;
        assert!(session.has_exited());
        assert!(session.start_retire(true).is_none());
        assert!(session.kill().is_ok());

        // Also verify a live session's second start_retire returns None (idempotent).
        let opts_live = PtyOptions {
            shell_path: "/bin/sh".into(),
            shell_args: vec!["-c".into(), "sleep 30".into()],
            cwd: dir.path().to_path_buf(),
            env: test_env(dir.path()),
            cols: 80,
            rows: 24,
        };
        let (live, _out2) = spawn(&opts_live).expect("spawn live");
        let first = live.start_retire(true);
        assert!(first.is_some());
        assert!(live.start_retire(true).is_none());
        if let Some(plan) = first
            && !plan.wait_until(Instant::now() + Duration::from_secs(2))
        {
            plan.escalate_if_alive();
        }
        let _ = live.wait_exit().await;
    }

    #[tokio::test]
    async fn retire_kills_hup_immune_fg_job_runs_exit_trap_and_preserves_bg_job() {
        let dir = tempfile::tempdir().expect("tempdir");
        let trap_file = dir.path().join("trap_ran");
        let fg_pid_file = dir.path().join("fg.pid");
        let bg_pid_file = dir.path().join("bg.pid");
        let opts = PtyOptions {
            shell_path: "/bin/zsh".into(),
            shell_args: vec!["-i".into(), "-f".into()],
            cwd: dir.path().to_path_buf(),
            env: test_env(dir.path()),
            cols: 80,
            rows: 24,
        };
        let (session, _out) = spawn(&opts).expect("spawn zsh");
        let cmd = format!(
            "trap 'printf ran > {trap}' EXIT\n\
             set -m\n\
             nohup sh -c 'sleep 30' >/dev/null 2>&1 & echo $! > {bg}\n\
             sh -c 'trap \"\" HUP; echo $$ > {fg}; sleep 30'\n",
            trap = trap_file.display(),
            bg = bg_pid_file.display(),
            fg = fg_pid_file.display(),
        );
        session.write(cmd.into_bytes()).await.expect("write");
        let deadline = Instant::now() + Duration::from_secs(5);
        while (!fg_pid_file.exists() || !bg_pid_file.exists()) && Instant::now() < deadline {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        let fg_pid: u32 = std::fs::read_to_string(&fg_pid_file)
            .expect("fg pid")
            .trim()
            .parse()
            .expect("parse fg");
        let bg_pid: u32 = std::fs::read_to_string(&bg_pid_file)
            .expect("bg pid")
            .trim()
            .parse()
            .expect("parse bg");
        let root_pid = session.pid().expect("root pid");
        assert!(fg_pid != root_pid && bg_pid != root_pid && fg_pid != bg_pid);

        // Give the shell a moment to settle into its foreground job.
        tokio::time::sleep(Duration::from_millis(200)).await;

        let plan = session.start_retire(true).expect("start_retire");
        let exited = plan.wait_until(Instant::now() + Duration::from_secs(2));
        if !exited {
            plan.escalate_if_alive();
        }
        let _ = session.wait_exit().await;

        // 1) Shell ran its EXIT trap (proves SIGHUP, not SIGKILL).
        assert_eq!(
            std::fs::read_to_string(&trap_file).unwrap_or_default(),
            "ran",
            "Root shell did not run EXIT trap on graceful close"
        );
        // 2) Foreground job ignoring SIGHUP (separate process group) must be dead.
        let kill_wait = Instant::now() + Duration::from_secs(2);
        while pid_alive(fg_pid) && Instant::now() < kill_wait {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        assert!(
            !pid_alive(fg_pid),
            "HUP-immune foreground job survived retire"
        );
        // 3) Background nohup job (separate non-fg group) must have been preserved by the sweep.
        let bg_survived = pid_alive(bg_pid);
        // Always clean up the test's own background job!
        // SAFETY: `bg_pid` was spawned by this test above.
        unsafe {
            let _ = libc::kill(bg_pid as i32, libc::SIGKILL);
        }
        assert!(
            bg_survived,
            "Shell background job was killed instead of preserved for SIGHUP"
        );
    }

    #[tokio::test]
    async fn claim_then_immediate_drop_returns_fast_and_kills_hup_immune_fg_job() {
        let dir = tempfile::tempdir().expect("tempdir");
        let fg_pid_file = dir.path().join("fg.pid");
        let opts = PtyOptions {
            shell_path: "/bin/zsh".into(),
            shell_args: vec!["-i".into(), "-f".into()],
            cwd: dir.path().to_path_buf(),
            env: test_env(dir.path()),
            cols: 80,
            rows: 24,
        };
        let (session, _out) = spawn(&opts).expect("spawn zsh");
        let cmd = format!(
            "set -m\nsh -c 'trap \"\" HUP; echo $$ > {fg}; sleep 30'\n",
            fg = fg_pid_file.display(),
        );
        session.write(cmd.into_bytes()).await.expect("write");
        let deadline = Instant::now() + Duration::from_secs(5);
        while !fg_pid_file.exists() && Instant::now() < deadline {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        let fg_pid: u32 = std::fs::read_to_string(&fg_pid_file)
            .expect("fg pid")
            .trim()
            .parse()
            .expect("parse fg");
        tokio::time::sleep(Duration::from_millis(150)).await;

        // Claim synchronously, spawn retire thread, then call kill() (as Drop does) immediately.
        assert!(session.try_claim_retire());
        let bg = Arc::clone(&session);
        let handle = std::thread::spawn(move || {
            if let Some(plan) = bg.run_claimed_retire(true)
                && !plan.wait_until(Instant::now() + Duration::from_secs(2))
            {
                plan.escalate_if_alive();
            }
        });
        let drop_start = Instant::now();
        assert!(session.kill().is_ok());
        assert!(
            drop_start.elapsed() < Duration::from_millis(50),
            "kill() blocked on reap_guard: {:?}",
            drop_start.elapsed()
        );
        handle.join().expect("retire thread");
        let wait = Instant::now() + Duration::from_secs(2);
        while pid_alive(fg_pid) && Instant::now() < wait {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        assert!(
            !pid_alive(fg_pid),
            "Drop raced with terminate_async and left HUP-immune fg job alive"
        );
    }
}
