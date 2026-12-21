use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::time::Duration;

use tokio_util::sync::CancellationToken;

use crate::admission::Tier;
use crate::env::EnvDelta;
use crate::error::GitError;

/// `DEFAULT_GIT_MAX_BUFFER` in `src/main/git/command-runner/git-exec-options.ts:2`.
pub const DEFAULT_MAX_BUFFER: usize = 10 * 1024 * 1024;

/// Where a git call runs. Only `Local` is implemented in this crate.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub enum HostTarget {
    #[default]
    Local,
    /// Windows only; TS uses `buildWslExecArgs` (`--exec`, never `--`).
    Wsl {
        distro: String,
    },
    Ssh {
        host_id: String,
    },
}

/// The fully resolved child process, before spawning.
#[derive(Debug, Clone)]
pub struct ProcessSpec {
    pub program: OsString,
    pub args: Vec<OsString>,
    pub cwd: PathBuf,
    pub env: EnvDelta,
}

/// Rewrites a local spec for another host (WSL exec wrapper, SSH exec). Implemented by T2x/T3x.
pub trait GitHostRouter: Send + Sync {
    fn route(&self, host: &HostTarget, spec: ProcessSpec) -> Result<ProcessSpec, GitError>;
}

/// Default router: runs local calls untouched and refuses every other host.
pub struct LocalOnlyRouter;

impl GitHostRouter for LocalOnlyRouter {
    fn route(&self, host: &HostTarget, spec: ProcessSpec) -> Result<ProcessSpec, GitError> {
        match host {
            HostTarget::Local => Ok(spec),
            other => Err(GitError::HostUnavailable(format!("{other:?}"))),
        }
    }
}

#[derive(Debug, Clone)]
pub struct GitCommand {
    pub args: Vec<OsString>,
    pub cwd: PathBuf,
    pub tier: Tier,
    pub host: HostTarget,
    /// Writes keep git's default locking; reads set `GIT_OPTIONAL_LOCKS=0`.
    pub write: bool,
    pub offline: bool,
    pub config: Vec<(String, String)>,
    pub stdin: Option<Vec<u8>>,
    pub timeout: Option<Duration>,
    pub max_stdout: usize,
    pub max_stderr: usize,
    /// Keep the bounded tail of both streams and still require a successful exit.
    pub allow_truncated: bool,
    pub cancel: Option<CancellationToken>,
}

impl GitCommand {
    pub fn new<I, S>(cwd: impl AsRef<Path>, args: I) -> Self
    where
        I: IntoIterator<Item = S>,
        S: Into<OsString>,
    {
        Self {
            args: args.into_iter().map(Into::into).collect(),
            cwd: cwd.as_ref().to_path_buf(),
            tier: Tier::Status,
            host: HostTarget::Local,
            write: false,
            offline: false,
            config: Vec::new(),
            stdin: None,
            timeout: None,
            max_stdout: DEFAULT_MAX_BUFFER,
            max_stderr: DEFAULT_MAX_BUFFER,
            allow_truncated: false,
            cancel: None,
        }
    }

    pub fn tier(mut self, tier: Tier) -> Self {
        self.tier = tier;
        self
    }

    pub fn host(mut self, host: HostTarget) -> Self {
        self.host = host;
        self
    }

    pub fn write(mut self) -> Self {
        self.write = true;
        self
    }

    pub fn offline(mut self) -> Self {
        self.offline = true;
        self
    }

    pub fn config(mut self, key: impl Into<String>, value: impl Into<String>) -> Self {
        self.config.push((key.into(), value.into()));
        self
    }

    pub fn stdin(mut self, bytes: Vec<u8>) -> Self {
        self.stdin = Some(bytes);
        self
    }

    pub fn timeout(mut self, timeout: Duration) -> Self {
        self.timeout = Some(timeout);
        self
    }

    pub fn max_stdout(mut self, bytes: usize) -> Self {
        self.max_stdout = bytes;
        self
    }

    pub fn allow_truncated(mut self) -> Self {
        self.allow_truncated = true;
        self
    }

    pub fn cancel(mut self, token: CancellationToken) -> Self {
        self.cancel = Some(token);
        self
    }
}

#[derive(Debug, Clone)]
pub struct GitOutput {
    pub code: Option<i32>,
    pub stdout: Vec<u8>,
    pub stderr: Vec<u8>,
    /// At least one stream exceeded its limit.
    pub truncated: bool,
    pub queue_wait: Duration,
}

impl GitOutput {
    pub fn success(&self) -> bool {
        self.code == Some(0)
    }

    pub fn stdout_lossy(&self) -> String {
        String::from_utf8_lossy(&self.stdout).into_owned()
    }

    pub fn stderr_lossy(&self) -> String {
        String::from_utf8_lossy(&self.stderr).trim().to_owned()
    }

    /// Turn a non-zero exit into `GitError::Failed`.
    pub fn into_ok(self) -> Result<Self, GitError> {
        if self.success() {
            return Ok(self);
        }
        Err(GitError::Failed {
            code: self.code,
            stderr: self.stderr_lossy(),
        })
    }
}
