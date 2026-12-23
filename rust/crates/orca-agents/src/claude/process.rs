use std::{ffi::OsString, io, path::PathBuf, process::Stdio, time::Duration};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    process::{Child, ChildStdout, Command},
    time::timeout,
};
use uuid::Uuid;

#[derive(Clone, Copy, Debug, PartialEq, Eq, thiserror::Error)]
pub enum Error {
    #[error("Claude CLI missing from the login PATH")]
    Missing,
    #[error("Claude CLI rejected a required option. Update Claude Code")]
    TooOld,
    #[error("Claude is signed out. Sign in with the Claude CLI")]
    SignedOut,
    #[error("Claude exited or failed to initialize at startup")]
    Startup,
    #[error("Claude stopped responding")]
    Timeout,
    #[error("Claude session ended")]
    Closed,
    #[error("Claude rejected the control request")]
    Rejected,
    #[error("Invalid or oversized Claude input")]
    Invalid,
    #[error("Claude request is no longer pending")]
    Expired,
    #[error("Cannot verify Claude process tree shutdown")]
    Shutdown,
}

impl From<io::Error> for Error {
    fn from(_: io::Error) -> Self {
        Self::Startup
    }
}

#[derive(Default, Clone, Copy, PartialEq, Eq)]
pub enum Mode {
    #[default]
    Ask,
    AcceptEdits,
    Auto,
    Plan,
    FullAccess,
}
impl Mode {
    pub(super) fn wire(self) -> &'static str {
        match self {
            Self::Ask => "default",
            Self::AcceptEdits => "acceptEdits",
            Self::Auto => "auto",
            Self::Plan => "plan",
            Self::FullAccess => "bypassPermissions",
        }
    }
}

/// Parent-session stamps and Orca's own credentials (`parent-agent-session-env.ts`), plus
/// inherited launch selectors. Keys set below are re-added.
const STRIPPED_ENV: &[&str] = &[
    "CLAUDECODE",
    "CLAUDE_CODE_CHILD_SESSION",
    "CLAUDE_CODE_SESSION_ID",
    "CLAUDE_CODE_BRIDGE_SESSION_ID",
    "CLAUDE_CODE_HOST_SESSION_ID",
    "CLAUDE_CODE_SESSION_ATTENDED",
    "CLAUDE_CODE_MESSAGING_SOCKET",
    "CLAUDE_CODE_MESSAGING_TOKEN",
    "CLAUDE_CODE_EXECPATH",
    "CLAUDE_CODE_DESKTOP_APP_VERSION",
    "CLAUDE_EFFORT",
    "CLAUDE_PID",
    "CODEX_THREAD_ID",
    "CODEX_SESSION_ID",
    "CODEX_TOOL_CALL_ID",
    "CODEX_VERSION",
    "CODEX_CI",
    "CODEX_PERMISSION_PROFILE",
    "CODEX_APPLY_PATCH_PRESERVE_LINE_ENDINGS",
    "CODEX_PLUGIN_METRICS_OUTPUT",
    "CODEX_WINDOWS_REGISTERED_CORE",
    "ORCA_AZURE_DEVOPS_TOKEN",
    "ORCA_AZURE_DEVOPS_PAT",
    "ORCA_AZURE_DEVOPS_ACCESS_TOKEN",
    "ORCA_GITEA_TOKEN",
    "ORCA_BITBUCKET_ACCESS_TOKEN",
    "ORCA_BITBUCKET_API_TOKEN",
    "CLAUDE_CONFIG_DIR",
    "ORCA_CLAUDE_PROFILE_POINTER",
    "ORCA_CLAUDE_INJECTED_CONFIG_DIR",
    "ORCA_CLAUDE_USER_CONFIG_DIR",
    "ORCA_CHAT_SCRATCH_DIR",
    "ORCA_CHAT_VISUALS_DIR",
    "NODE_OPTIONS",
    "DEBUG",
];

/// Trusted daemon configuration. Never derive invocation options from provider records.
pub struct Launch {
    pub cwd: PathBuf,
    pub id: Uuid,
    pub resume: bool,
    pub model: Option<String>,
    pub mode: Mode,
    pub mcp_config: Option<String>,
    pub strict_mcp: bool,
    /// Resolved by the trusted launcher only when supported by the selected CLI.
    pub summarized_thinking: bool,
    pub chrome: bool,
    pub prompt_suggestions: bool,
}
impl Launch {
    pub fn new(cwd: PathBuf) -> Self {
        Self {
            cwd,
            id: Uuid::new_v4(),
            resume: false,
            model: None,
            mode: Mode::Ask,
            mcp_config: None,
            strict_mcp: false,
            summarized_thinking: false,
            chrome: false,
            prompt_suggestions: false,
        }
    }

    fn command(&self, daemon: PathBuf, program: PathBuf, path: OsString) -> io::Result<Command> {
        let mut cmd = Command::new(daemon);
        cmd.arg("--claude-provider");
        #[cfg(unix)]
        cmd.args([
            "--cli-input-fd7",
            "250",
            "500",
            "session",
            "stdin-end-and-sigterm",
            "--",
        ]);
        #[cfg(windows)]
        cmd.creation_flags(0x08000000).kill_on_drop(true);
        cmd.arg(program).args([
            "--output-format",
            "stream-json",
            "--verbose",
            "--input-format",
            "stream-json",
        ]);
        if let Some(model) = &self.model {
            cmd.arg(format!("--model={model}"));
        }
        cmd.arg("--permission-prompt-tool=stdio");
        if self.resume {
            cmd.arg(format!("--resume={}", self.id));
        }
        if let Some(config) = &self.mcp_config {
            cmd.arg("--mcp-config").arg(config);
        }
        cmd.arg("--setting-sources=user,project,local");
        if self.strict_mcp {
            cmd.arg("--strict-mcp-config");
        }
        if self.mode != Mode::FullAccess {
            cmd.arg(format!("--permission-mode={}", self.mode.wire()));
        }
        cmd.arg("--include-partial-messages");
        if !self.resume {
            cmd.arg(format!("--session-id={}", self.id));
        }
        cmd.arg("--replay-user-messages");
        if self.mode == Mode::FullAccess {
            cmd.arg("--dangerously-skip-permissions");
        }
        if self.summarized_thinking {
            cmd.args(["--thinking-display", "summarized"]);
        }
        if self.chrome && std::env::var_os("CLAUDE_CODE_ENABLE_CFC").is_none() {
            cmd.arg("--chrome");
        }
        // Ambient Anthropic auth stays, as today. Accounts that replace it are a later slice.
        for key in STRIPPED_ENV {
            cmd.env_remove(key);
        }
        for (key, value) in [
            ("CLAUDE_CODE_ENABLE_BG_SHELL_PRESSURE_REAP", "1"),
            ("CLAUDE_CODE_SDK_READS_SESSION_STATE", "1"),
        ] {
            if std::env::var_os(key).is_none() {
                cmd.env(key, value);
            }
        }
        if std::env::var_os("BUN_ENABLE_CRASH_REPORTING").is_none()
            && std::env::var_os("BUN_CRASH_REPORT_URL").is_none()
        {
            cmd.env("BUN_ENABLE_CRASH_REPORTING", "0");
        }
        cmd.env("CLAUDE_CODE_ENTRYPOINT", "orca")
            .env("CLAUDE_AGENT_SDK_VERSION", "0.3.346")
            .env("CLAUDE_CODE_EMIT_SESSION_STATE_EVENTS", "1")
            .env("PATH", path)
            .current_dir(&self.cwd)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        Ok(cmd)
    }
}

fn resolve() -> Result<(PathBuf, OsString), Error> {
    let path = orca_os::process::effective_path().ok_or(Error::Missing)?;
    let program = std::env::split_paths(&path)
        .map(|dir| {
            dir.join(if cfg!(windows) {
                "claude.exe"
            } else {
                "claude"
            })
        })
        .find(|p| {
            let Ok(metadata) = p.metadata() else {
                return false;
            };
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                if metadata.permissions().mode() & 0o111 == 0 {
                    return false;
                }
            }
            metadata.is_file()
        })
        .ok_or(Error::Missing)?;
    #[cfg(windows)]
    let path = {
        use orca_os::process::path_budget::{FitOptions, fit_segments};
        let env = std::env::vars().collect();
        let parts = path
            .to_string_lossy()
            .split(';')
            .map(str::to_owned)
            .collect::<Vec<_>>();
        OsString::from(
            fit_segments(
                &parts,
                &FitOptions {
                    env: Some(&env),
                    ..Default::default()
                },
            )
            .join(";"),
        )
    };
    Ok((program, path))
}

pub(super) fn classify(text: &str) -> Error {
    let text = text.to_ascii_lowercase();
    if text.contains("unknown option '--") {
        Error::TooOld
    } else if [
        "not logged in",
        "not signed in",
        "authentication_failed",
        "please run /login",
        "invalid api key",
    ]
    .iter()
    .any(|s| text.contains(s))
    {
        Error::SignedOut
    } else {
        Error::Startup
    }
}

#[cfg(unix)]
type Input = tokio::net::UnixStream;
#[cfg(windows)]
type Input = tokio::process::ChildStdin;

pub(super) struct Process {
    pub input: Input,
    pub output: ChildStdout,
    child: Child,
    stderr: tokio::task::JoinHandle<Error>,
    #[cfg(unix)]
    owner: Input,
    #[cfg(unix)]
    outcome: Input,
    #[cfg(windows)]
    job: orca_os::process::TreeHandle,
}

impl Process {
    pub async fn start(launch: &Launch, daemon: PathBuf) -> Result<Self, Error> {
        let (program, path) = tokio::task::spawn_blocking(resolve)
            .await
            .map_err(|_| Error::Startup)??;
        let cmd = launch.command(daemon, program, path)?;
        #[cfg(unix)]
        let (mut child, owner, outcome, input) = timeout(Duration::from_secs(10), gated(cmd))
            .await
            .map_err(|_| Error::Timeout)??;
        #[cfg(windows)]
        let (mut child, job, input) = {
            let mut cmd = cmd;
            let mut child = cmd.spawn()?;
            let job = orca_os::process::TreeHandle::attach(&child)?;
            let mut input = child.stdin.take().ok_or(Error::Startup)?;
            input.write_all(&[1]).await?;
            if child
                .stdout
                .as_mut()
                .ok_or(Error::Startup)?
                .read_u8()
                .await?
                != 1
            {
                return Err(Error::Startup);
            }
            (child, job, input)
        };
        let output = child.stdout.take().ok_or(Error::Startup)?;
        let mut err = child.stderr.take().ok_or(Error::Startup)?;
        let stderr = tokio::spawn(async move {
            let mut buf = [0; 4096];
            let mut tail = Vec::new();
            while let Ok(n) = err.read(&mut buf).await {
                if n == 0 {
                    break;
                }
                tail.extend_from_slice(&buf[..n]);
                if tail.len() > 8192 {
                    tail.drain(..tail.len() - 8192);
                }
            }
            classify(&String::from_utf8_lossy(&tail))
        });
        Ok(Self {
            input,
            output,
            child,
            stderr,
            #[cfg(unix)]
            owner,
            #[cfg(unix)]
            outcome,
            #[cfg(windows)]
            job,
        })
    }

    pub async fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        // Descendants may hold stdout after the leader has exited.
        #[cfg(unix)]
        let exit = self.outcome.read_u8();
        #[cfg(windows)]
        let exit = self.child.wait();
        tokio::select! {
            biased;
            n=self.output.read(buf)=>n,
            _=exit=>Ok(0),
        }
    }

    pub async fn stop(mut self) -> Result<Error, Error> {
        drop(self.input);
        let stopped = timeout(Duration::from_secs(10), async {
            #[cfg(unix)]
            {
                self.owner.shutdown().await?;
                let mut proof = Vec::new();
                self.owner.take(64).read_to_end(&mut proof).await?;
                if proof != b"group-absent\n" {
                    return Err(Error::Shutdown);
                }
            }
            #[cfg(windows)]
            {
                self.job.terminate();
                if self.job.verify_gone().await != orca_os::process::KillVerdict::Exited {
                    return Err(Error::Shutdown);
                }
            }
            self.child.wait().await?;
            Ok::<(), Error>(())
        })
        .await;
        let diagnostic = timeout(Duration::from_secs(2), &mut self.stderr).await;
        self.stderr.abort();
        stopped.ok().and_then(Result::ok).ok_or(Error::Shutdown)?;
        Ok(diagnostic
            .ok()
            .and_then(Result::ok)
            .unwrap_or(Error::Startup))
    }
}

#[cfg(unix)]
async fn gated(mut cmd: Command) -> Result<(Child, Input, Input, Input), Error> {
    use std::os::{
        fd::{AsRawFd, FromRawFd, OwnedFd},
        unix::net::UnixStream,
    };
    let mut ends = Vec::new();
    let mut channel = || -> io::Result<Input> {
        let (local, remote) = UnixStream::pair()?;
        local.set_nonblocking(true)?;
        // SAFETY: duplicate into an owned descriptor outside the target range 3..=7.
        let fd = unsafe { libc::fcntl(remote.as_raw_fd(), libc::F_DUPFD_CLOEXEC, 8) };
        if fd < 0 {
            return Err(io::Error::last_os_error());
        }
        // SAFETY: fcntl returned a fresh descriptor.
        ends.push(unsafe { OwnedFd::from_raw_fd(fd) });
        Input::from_std(local)
    };
    let (owner, mut gate, mut status, outcome, input) =
        (channel()?, channel()?, channel()?, channel()?, channel()?);
    // SAFETY: only async-signal-safe descriptor operations between fork and exec.
    unsafe {
        cmd.pre_exec(move || {
            for (index, end) in ends.iter().enumerate() {
                if libc::dup2(end.as_raw_fd(), 3 + index as i32) < 0 {
                    return Err(io::Error::last_os_error());
                }
            }
            Ok(())
        });
    }
    let mut child = cmd.spawn()?;
    // Drop the command's copies before waiting for status EOF.
    drop(cmd);
    drop(child.stdin.take());
    let mut line = Vec::new();
    loop {
        let byte = status.read_u8().await?;
        if byte == b'\n' {
            break;
        }
        if line.len() >= 128 {
            return Err(Error::Startup);
        }
        line.push(byte);
    }
    let ready: serde_json::Value = serde_json::from_slice(&line).map_err(|_| Error::Startup)?;
    if !ready["watcherPid"].is_u64() || !ready["leaderPid"].is_u64() {
        return Err(Error::Startup);
    }
    gate.write_all(b"g\n").await?;
    line.clear();
    status.take(128).read_to_end(&mut line).await?;
    if !line.is_empty() {
        let failure: serde_json::Value =
            serde_json::from_slice(&line).map_err(|_| Error::Startup)?;
        return Err(if failure["errno"] == libc::ENOENT {
            Error::Missing
        } else {
            Error::Startup
        });
    }
    Ok((child, owner, outcome, input))
}
