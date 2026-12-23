//! Async process host (T05): byte-capped output, timeouts, verified tree kill.

pub mod login_path;
pub mod path_budget;
pub mod probe;
pub mod pty_retire;
pub mod table;
mod tree;

pub use login_path::{effective_path, login_shell_path, merge_paths};

use std::future::Future;
use std::io;
use std::path::PathBuf;
use std::process::Stdio;
use std::time::Duration;

use tokio::io::{AsyncRead, AsyncReadExt, AsyncWriteExt};
use tokio::process::Command;

#[cfg(windows)]
pub use tree::TreeHandle;
pub use tree::{KillVerdict, kill_process_tree};

pub const DEFAULT_OUTPUT_CAP: usize = 16 * 1024 * 1024;
const KILL_REAP_WAIT: Duration = Duration::from_secs(2);

#[derive(Debug, Clone)]
pub struct ProcessSpec {
    pub program: String,
    pub args: Vec<String>,
    pub cwd: Option<PathBuf>,
    /// Added to (or, with `clear_env`, replacing) the inherited environment.
    pub env: Vec<(String, String)>,
    pub clear_env: bool,
    pub stdin: Option<Vec<u8>>,
    pub keep_tail: bool,
    pub max_stdout_bytes: usize,
    pub max_stderr_bytes: usize,
    pub timeout: Option<Duration>,
    /// Unix: start in a new session (`setsid`) without a controlling terminal.
    pub new_session: bool,
}

impl ProcessSpec {
    pub fn new(
        program: impl Into<String>,
        args: impl IntoIterator<Item = impl Into<String>>,
    ) -> Self {
        Self {
            program: program.into(),
            args: args.into_iter().map(Into::into).collect(),
            cwd: None,
            env: Vec::new(),
            clear_env: false,
            stdin: None,
            keep_tail: false,
            max_stdout_bytes: DEFAULT_OUTPUT_CAP,
            max_stderr_bytes: DEFAULT_OUTPUT_CAP,
            timeout: None,
            new_session: false,
        }
    }
}

#[derive(Debug, Clone, Default)]
pub struct ProcessOutput {
    /// `None` when the process was killed by a signal or by the timeout.
    pub exit_code: Option<i32>,
    pub stdout: Vec<u8>,
    pub stderr: Vec<u8>,
    pub stdout_truncated: bool,
    pub stderr_truncated: bool,
    pub timed_out: bool,
    /// Set only when the tree was killed (timeout).
    pub tree_kill: Option<KillVerdict>,
}

#[derive(Debug, thiserror::Error)]
pub enum ProcessError {
    #[error("failed to spawn `{program}`: {source}")]
    Spawn {
        program: String,
        #[source]
        source: io::Error,
    },
    #[error("process I/O failed: {0}")]
    Io(#[source] io::Error),
}

pub trait ProcessHost: Send + Sync {
    fn run(
        &self,
        spec: ProcessSpec,
    ) -> impl Future<Output = Result<ProcessOutput, ProcessError>> + Send;
}

#[derive(Debug, Default, Clone, Copy)]
pub struct TokioProcessHost;

struct Capped {
    buf: Vec<u8>,
    truncated: bool,
}

/// Reads to EOF, keeping at most `cap` bytes. Keeps draining past the cap so the child never blocks on a full pipe.
async fn read_capped<R: AsyncRead + Unpin>(mut r: R, cap: usize, tail: bool, out: &mut Capped) {
    let mut chunk = [0u8; 8192];
    loop {
        let n = match r.read(&mut chunk).await {
            Ok(0) | Err(_) => return,
            Ok(n) => n,
        };
        let take = n.min(cap.saturating_sub(out.buf.len()));
        if tail && take < n {
            let keep = n.min(cap);
            let drop = out.buf.len().saturating_sub(cap - keep);
            out.buf.drain(..drop);
            out.buf.extend_from_slice(&chunk[n - keep..n]);
        } else {
            out.buf.extend_from_slice(&chunk[..take]);
        }
        out.truncated |= take < n;
    }
}

async fn write_stdin(stdin: Option<tokio::process::ChildStdin>, data: Option<Vec<u8>>) {
    if let (Some(mut pipe), Some(data)) = (stdin, data) {
        // A child that exits early closes the pipe; that is not an error for the caller.
        let _ = pipe.write_all(&data).await;
    }
}

fn build_command(spec: &ProcessSpec) -> Command {
    #[cfg(windows)]
    let mut cmd = windows_command(spec);
    #[cfg(unix)]
    let mut cmd = Command::new(&spec.program);
    cmd.args(&spec.args)
        .stdin(if spec.stdin.is_some() {
            Stdio::piped()
        } else {
            Stdio::null()
        })
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true);
    if let Some(cwd) = &spec.cwd {
        cmd.current_dir(cwd);
    }
    #[cfg(unix)]
    if spec.clear_env {
        cmd.env_clear();
    }
    cmd.envs(
        spec.env
            .iter()
            .filter(|(k, _)| !cfg!(windows) || !k.eq_ignore_ascii_case("PATH"))
            .map(|(k, v)| (k, v)),
    );
    #[cfg(unix)]
    if spec.new_session {
        // SAFETY: `setsid()` is async-signal-safe and takes no pointers.
        unsafe {
            cmd.pre_exec(|| {
                if nix::libc::setsid() == -1 {
                    return Err(io::Error::last_os_error());
                }
                Ok(())
            });
        }
    } else {
        cmd.process_group(0);
    }
    #[cfg(windows)]
    {
        use windows_sys::Win32::System::Threading::{CREATE_NO_WINDOW, CREATE_SUSPENDED};
        cmd.creation_flags(CREATE_NO_WINDOW | CREATE_SUSPENDED);
    }
    cmd
}

/// Children inherit PATH; keep it under the Windows budget without logging its contents.
#[cfg(windows)]
fn windows_command(spec: &ProcessSpec) -> Command {
    use std::collections::HashMap;
    let mut env = HashMap::new();
    for key in ["PATH", "SystemRoot", "WINDIR"] {
        let value = spec
            .env
            .iter()
            .rev()
            .find(|(k, _)| k.eq_ignore_ascii_case(key))
            .map(|(_, v)| v.clone())
            .or_else(|| {
                if spec.clear_env {
                    None
                } else {
                    std::env::var_os(key).map(|v| v.to_string_lossy().into_owned())
                }
            });
        if let Some(value) = value {
            env.insert(key.to_owned(), value);
        }
    }
    let mut cmd = Command::new(&spec.program);
    if spec.clear_env {
        cmd.env_clear();
    }
    let Some(full) = env.get("PATH").cloned() else {
        return cmd;
    };
    if !path_budget::bound_path_env(&mut env, &Default::default()) {
        cmd.env("PATH", full);
        return cmd;
    }
    // Resolve before trimming so a tool in a displaced tail directory remains launchable.
    let program = std::path::Path::new(&spec.program);
    if program.file_name() == Some(program.as_os_str()) {
        let mut exe = program.to_owned();
        if exe.extension().is_none() {
            exe.set_extension("exe");
        }
        if let Some(path) = std::env::split_paths(&full)
            .filter(|p| p.is_absolute())
            .map(|p| p.join(&exe))
            .find(|p| p.is_file())
        {
            cmd = Command::new(path);
            if spec.clear_env {
                cmd.env_clear();
            }
        }
    }
    cmd.env("PATH", &env["PATH"]);
    cmd
}

impl ProcessHost for TokioProcessHost {
    async fn run(&self, spec: ProcessSpec) -> Result<ProcessOutput, ProcessError> {
        let (mut child, tree, spec) = tokio::task::spawn_blocking(move || {
            let child = build_command(&spec)
                .spawn()
                .map_err(|source| ProcessError::Spawn {
                    program: spec.program.clone(),
                    source,
                })?;
            let tree = tree::TreeHandle::attach(&child).map_err(ProcessError::Io)?;
            Ok::<_, ProcessError>((child, tree, spec))
        })
        .await
        .map_err(|e| ProcessError::Io(io::Error::other(e)))??;
        let (stdin, stdout, stderr) =
            (child.stdin.take(), child.stdout.take(), child.stderr.take());
        let mut out = Capped {
            buf: Vec::new(),
            truncated: false,
        };
        let mut err = Capped {
            buf: Vec::new(),
            truncated: false,
        };
        let io_work = async {
            let (status, (), (), ()) = tokio::join!(
                child.wait(),
                write_stdin(stdin, spec.stdin),
                async {
                    if let Some(s) = stdout {
                        read_capped(s, spec.max_stdout_bytes, spec.keep_tail, &mut out).await;
                    }
                },
                async {
                    if let Some(s) = stderr {
                        read_capped(s, spec.max_stderr_bytes, spec.keep_tail, &mut err).await;
                    }
                },
            );
            status
        };
        let (status, timed_out) = match spec.timeout {
            Some(limit) => match tokio::time::timeout(limit, io_work).await {
                Ok(status) => (Some(status), false),
                Err(_) => (None, true),
            },
            None => (Some(io_work.await), false),
        };
        let mut result = ProcessOutput {
            stdout_truncated: out.truncated,
            stderr_truncated: err.truncated,
            timed_out,
            ..ProcessOutput::default()
        };
        match status {
            Some(Ok(s)) => result.exit_code = s.code(),
            Some(Err(e)) => return Err(ProcessError::Io(e)),
            None => {}
        }
        if timed_out {
            result.tree_kill = Some(kill_tree(&mut child, &tree).await);
        }
        result.stdout = out.buf;
        result.stderr = err.buf;
        Ok(result)
    }
}

/// Runs `TokioProcessHost::run` synchronously from any thread (including inside a tokio runtime).
pub fn run_bounded_blocking(spec: ProcessSpec) -> Result<ProcessOutput, ProcessError> {
    let exec = move || {
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .map_err(ProcessError::Io)?;
        rt.block_on(TokioProcessHost.run(spec))
    };
    if tokio::runtime::Handle::try_current().is_ok() {
        std::thread::spawn(exec)
            .join()
            .map_err(|_| ProcessError::Io(io::Error::other("bounded runner thread panicked")))?
    } else {
        exec()
    }
}

/// Kills the whole tree, reaps the root, then asks the OS whether anything is left.
async fn kill_tree(child: &mut tokio::process::Child, tree: &tree::TreeHandle) -> KillVerdict {
    tree.terminate();
    let _ = tokio::time::timeout(KILL_REAP_WAIT, child.wait()).await;
    tree.verify_gone().await
}

#[cfg(all(test, unix))]
mod tests;

#[cfg(all(test, windows))]
mod windows_tests {
    use super::*;
    use std::os::windows::process::CommandExt;
    use windows_sys::Win32::System::Threading::CREATE_NO_WINDOW;

    #[test]
    fn tree_fixture() {
        match std::env::var("ORCA_TEST_TREE").as_deref() {
            Ok("root") => {
                let mut child = std::process::Command::new(std::env::current_exe().unwrap())
                    .args(["--exact", "process::windows_tests::tree_fixture"])
                    .env("ORCA_TEST_TREE", "leaf")
                    .creation_flags(CREATE_NO_WINDOW)
                    .spawn()
                    .unwrap();
                child.wait().unwrap();
            }
            Ok("leaf") => {
                std::fs::write("leaf.pid", std::process::id().to_string()).unwrap();
                std::thread::sleep(Duration::from_secs(60));
            }
            _ => {}
        }
    }

    #[tokio::test]
    async fn timeout_verifies_job_and_descendant_exit() {
        let dir = tempfile::tempdir().unwrap();
        let mut spec = ProcessSpec::new(
            std::env::current_exe().unwrap().to_string_lossy(),
            ["--exact", "process::windows_tests::tree_fixture"],
        );
        spec.env.push(("ORCA_TEST_TREE".into(), "root".into()));
        spec.cwd = Some(dir.path().to_owned());
        spec.timeout = Some(Duration::from_secs(3));
        let out = TokioProcessHost.run(spec).await.unwrap();
        assert_eq!(out.tree_kill, Some(KillVerdict::Exited));
        let pid: u32 = std::fs::read_to_string(dir.path().join("leaf.pid"))
            .unwrap()
            .parse()
            .unwrap();
        assert!(
            !table::read_process_table()
                .unwrap()
                .iter()
                .any(|row| row.pid == pid)
        );
    }
}
