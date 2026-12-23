use std::collections::HashMap;
use std::ffi::OsString;
use std::process::Stdio;
use std::sync::Arc;
use std::time::Duration;

use tokio::io::{AsyncRead, AsyncReadExt, AsyncWriteExt};
use tokio::process::{Child, Command};
use tokio::sync::OnceCell;
use tokio_util::sync::CancellationToken;

use crate::admission::{Admission, AdmissionConfig};
use crate::command::{
    GitCommand, GitHostRouter, GitOutput, HostTarget, LocalOnlyRouter, ProcessSpec,
};
use crate::env::{EnvOptions, build_env};
use crate::error::GitError;
use crate::version::GitVersion;

const READ_CHUNK: usize = 64 * 1024;
const TERM_GRACE: Duration = Duration::from_secs(1);

type Consumer<'a> = &'a mut (dyn FnMut(&[u8]) + Send + 'a);

pub struct GitRunner {
    program: OsString,
    routed: bool,
    admission: Admission,
    router: Arc<dyn GitHostRouter>,
    inherited: HashMap<String, String>,
    version: OnceCell<Option<GitVersion>>,
}

impl Default for GitRunner {
    fn default() -> Self {
        Self::new(AdmissionConfig::default())
    }
}

enum Outcome {
    Done {
        stdout: Capture,
        stderr: Capture,
        code: Option<i32>,
    },
    Cancelled,
    TimedOut(Duration),
}

struct Capture {
    bytes: Vec<u8>,
    exceeded: bool,
}

impl GitRunner {
    pub fn new(config: AdmissionConfig) -> Self {
        Self {
            program: OsString::from("git"),
            routed: false,
            admission: Admission::new(config),
            router: Arc::new(LocalOnlyRouter),
            inherited: std::env::vars_os()
                .filter_map(|(key, value)| {
                    let key = key.into_string().ok()?;
                    let key = if cfg!(windows) {
                        key.to_ascii_uppercase()
                    } else {
                        key
                    };
                    (key.starts_with("GIT_") || key == "SSH_ASKPASS")
                        .then(|| (key, value.to_string_lossy().into_owned()))
                })
                .collect(),
            version: OnceCell::new(),
        }
    }

    pub fn with_router(mut self, router: Arc<dyn GitHostRouter>) -> Self {
        self.router = router;
        self.routed = true;
        self
    }

    pub fn with_program(mut self, program: impl Into<OsString>) -> Self {
        self.program = program.into();
        self
    }

    pub(crate) fn native_reads(&self) -> bool {
        !self.routed && self.program == "git"
    }
    pub fn admission(&self) -> &Admission {
        &self.admission
    }

    /// Installed git version, probed once. `None` when git is missing or the output is unparsable.
    pub async fn version(&self) -> Option<GitVersion> {
        *self
            .version
            .get_or_init(|| async {
                let cwd = std::env::temp_dir();
                let out = self
                    .run(GitCommand::new(&cwd, ["--version"]).tier(crate::Tier::Interactive))
                    .await
                    .ok()?;
                GitVersion::parse(&out.stdout_lossy())
            })
            .await
    }

    /// Run git. Exit codes other than "not a repository" come back in `GitOutput.code`.
    pub async fn run(&self, cmd: GitCommand) -> Result<GitOutput, GitError> {
        self.run_checked(cmd, || true, std::future::ready(true), None)
            .await
    }

    /// Recheck ownership on admission and immediately before spawn. The preflight must not run git.
    pub async fn run_checked(
        &self,
        cmd: GitCommand,
        can_start: impl Fn() -> bool + Send,
        before_start: impl Future<Output = bool> + Send,
        stream: Option<Consumer<'_>>,
    ) -> Result<GitOutput, GitError> {
        self.run_process(cmd, can_start, before_start, stream, None)
            .await
    }

    pub(crate) async fn run_process(
        &self,
        cmd: GitCommand,
        can_start: impl Fn() -> bool + Send,
        before_start: impl Future<Output = bool> + Send,
        stream: Option<Consumer<'_>>,
        hook: Option<(OsString, Vec<(String, String)>)>,
    ) -> Result<GitOutput, GitError> {
        if cmd.host == HostTarget::Local
            && !tokio::fs::metadata(&cmd.cwd)
                .await
                .is_ok_and(|m| m.is_dir())
        {
            return Err(GitError::MissingCwd(cmd.cwd));
        }
        let cancel = cmd.cancel.clone().unwrap_or_default();
        let permit = tokio::select! {
            biased;
            () = cancel.cancelled() => return Err(GitError::Cancelled),
            permit = self.admission.acquire(cmd.tier) => permit,
        };

        if !can_start()
            || !tokio::select! {
                biased;
                () = cancel.cancelled() => false,
                ready = before_start => ready,
            }
        {
            return Err(GitError::Cancelled);
        }
        let mut config = cmd.config.clone();
        if !cmd.write {
            config.push(("core.fsmonitor".into(), "false".into()));
        }
        let mut env = build_env(
            &self.inherited,
            &EnvOptions {
                optional_locks_disabled: !cmd.write,
                config,
                offline: cmd.offline,
            },
        );
        let program = if let Some((program, vars)) = hook {
            env.set
                .retain(|(k, _)| !matches!(k.as_str(), "LANGUAGE" | "LANG" | "LC_ALL"));
            env.set.extend(vars);
            program
        } else {
            self.program.clone()
        };
        // An app opened from the Finder or Dock lacks the login-shell PATH that `gh`, hooks and
        // credential helpers need. The child's PATH is also where the program is looked up.
        #[cfg(unix)]
        if cmd.host == HostTarget::Local
            && let Some(path) = login_path().await
        {
            env.set.push(("PATH".into(), path));
        }
        // `core.editor` loses to an inherited GIT_EDITOR, and there is no terminal to edit in.
        if cmd.args.iter().any(|a| a == "--continue") {
            env.set.push(("GIT_EDITOR".into(), "true".into()));
        }
        let spec = self.router.route(
            &cmd.host,
            ProcessSpec {
                program,
                args: cmd.args.clone(),
                cwd: cmd.cwd.clone(),
                env,
            },
        )?;
        if cancel.is_cancelled() || !can_start() {
            return Err(GitError::Cancelled);
        }
        let output = self.execute(&cmd, spec, &cancel, stream).await;
        let mut output = output?;
        output.queue_wait = permit.queue_wait;
        if output.code == Some(128) && is_not_a_repo(&output.stderr) {
            return Err(GitError::NotARepo(cmd.cwd));
        }
        Ok(output)
    }

    async fn execute(
        &self,
        cmd: &GitCommand,
        spec: ProcessSpec,
        cancel: &CancellationToken,
        stream: Option<Consumer<'_>>,
    ) -> Result<GitOutput, GitError> {
        let mut child = spawn(&spec, cmd.stdin.is_some()).map_err(|e| match e.kind() {
            std::io::ErrorKind::NotFound => GitError::GitNotFound,
            _ => GitError::Io(e),
        })?;
        #[cfg(windows)]
        let job = crate::job::Job::attach(&child)?;
        let group = child.id();
        if let (Some(bytes), Some(mut stdin)) = (cmd.stdin.clone(), child.stdin.take()) {
            tokio::spawn(async move {
                // A closed pipe means git stopped reading; its exit status reports the real error.
                let _ = stdin.write_all(&bytes).await;
            });
        }
        let (Some(stdout), Some(stderr)) = (child.stdout.take(), child.stderr.take()) else {
            return Err(GitError::Io(std::io::Error::other("git pipes unavailable")));
        };

        let stop = CancellationToken::new();
        let timeout = cmd.timeout;
        let mut work = Box::pin(async {
            let (out, err) = tokio::join!(
                read_capped(stdout, cmd.max_stdout, &stop, cmd.allow_truncated, stream),
                read_capped(stderr, cmd.max_stderr, &stop, cmd.allow_truncated, None)
            );
            if stop.is_cancelled() {
                #[cfg(windows)]
                job.terminate();
                terminate(&mut child, group).await;
            }
            let status = child.wait().await;
            #[cfg(unix)]
            if cmd.write
                && let Some(pid) = group
            {
                wait_group_gone(pid).await;
            }
            #[cfg(windows)]
            if (cmd.write || stop.is_cancelled())
                && let Err(e) = job.wait().await
            {
                return (out, err, Err(e));
            }
            (out, err, status)
        });
        let outcome = tokio::select! {
            biased;
            () = cancel.cancelled() => Outcome::Cancelled,
            () = sleep_opt(timeout) => Outcome::TimedOut(timeout.unwrap_or_default()),
            (out, err, status) = &mut work => {
                let status = status?;
                Outcome::Done { stdout: out?, stderr: err?, code: status.code() }
            }
        };
        drop(work);

        match outcome {
            Outcome::Cancelled => {
                #[cfg(windows)]
                job.terminate();
                terminate(&mut child, group).await;
                #[cfg(windows)]
                job.wait().await?;
                Err(GitError::Cancelled)
            }
            Outcome::TimedOut(after) => {
                #[cfg(windows)]
                job.terminate();
                terminate(&mut child, group).await;
                #[cfg(windows)]
                job.wait().await?;
                Err(GitError::TimedOut(after))
            }
            Outcome::Done {
                stdout,
                stderr,
                code,
            } => {
                if stdout.exceeded && !cmd.allow_truncated {
                    return Err(GitError::OutputTooLarge {
                        stream: "stdout",
                        limit: cmd.max_stdout,
                    });
                }
                if stderr.exceeded && !cmd.allow_truncated {
                    return Err(GitError::OutputTooLarge {
                        stream: "stderr",
                        limit: cmd.max_stderr,
                    });
                }
                Ok(GitOutput {
                    code,
                    truncated: stdout.exceeded || stderr.exceeded,
                    stdout: stdout.bytes,
                    stderr: stderr.bytes,
                    queue_wait: Duration::ZERO,
                })
            }
        }
    }
}

async fn sleep_opt(timeout: Option<Duration>) {
    match timeout {
        Some(d) => tokio::time::sleep(d).await,
        None => std::future::pending().await,
    }
}

/// The first probe starts a login shell, so it runs off the async thread.
#[cfg(unix)]
async fn login_path() -> Option<String> {
    static PATH: tokio::sync::OnceCell<Option<String>> = tokio::sync::OnceCell::const_new();
    PATH.get_or_init(|| async {
        tokio::task::spawn_blocking(orca_os::process::effective_path)
            .await
            .ok()
            .flatten()
            .and_then(|path| path.into_string().ok())
    })
    .await
    .clone()
}

fn is_not_a_repo(stderr: &[u8]) -> bool {
    String::from_utf8_lossy(stderr).contains("not a git repository")
}

fn spawn(spec: &ProcessSpec, piped_stdin: bool) -> std::io::Result<Child> {
    let mut command = Command::new(&spec.program);
    command
        .args(&spec.args)
        .current_dir(&spec.cwd)
        .stdin(if piped_stdin {
            Stdio::piped()
        } else {
            Stdio::null()
        })
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true);
    for key in &spec.env.remove {
        command.env_remove(key);
    }
    for (key, value) in &spec.env.set {
        command.env(key, value);
    }
    #[cfg(unix)]
    command.process_group(0);
    // CREATE_NO_WINDOW: never flash a console from a GUI parent.
    #[cfg(windows)]
    command.creation_flags(0x0800_0000 | windows_sys::Win32::System::Threading::CREATE_SUSPENDED);
    command.spawn()
}

/// Read up to `cap` bytes. On overflow, signal `stop` so the caller kills git.
async fn read_capped<R: AsyncRead + Unpin>(
    mut reader: R,
    cap: usize,
    stop: &CancellationToken,
    keep_tail: bool,
    mut stream: Option<Consumer<'_>>,
) -> std::io::Result<Capture> {
    let mut bytes = std::collections::VecDeque::new();
    let mut chunk = vec![0u8; READ_CHUNK];
    let mut seen = 0usize;
    loop {
        let read = tokio::select! {
            () = stop.cancelled() => break,
            read = reader.read(&mut chunk) => read?,
        };
        if read == 0 {
            break;
        }
        seen = seen.saturating_add(read);
        if seen > cap && !keep_tail {
            stop.cancel();
            break;
        }
        if let Some(consume) = stream.as_mut() {
            consume(&chunk[..read]);
        } else {
            let tail = &chunk[read.saturating_sub(cap)..read];
            bytes.drain(..bytes.len().saturating_sub(cap - tail.len()));
            bytes.extend(tail);
        }
    }
    Ok(Capture {
        bytes: bytes.into(),
        exceeded: seen > cap,
    })
}

/// Stop git and everything it spawned (hooks, credential helpers), then wait for the exit.
async fn terminate(child: &mut Child, pid: Option<u32>) {
    #[cfg(not(unix))]
    let _ = pid;
    #[cfg(unix)]
    if let Some(pid) = pid {
        signal_group(pid, libc::SIGTERM);
    }
    #[cfg(not(unix))]
    let _ = child.start_kill();
    if tokio::time::timeout(TERM_GRACE, child.wait())
        .await
        .is_err()
    {
        #[cfg(unix)]
        if let Some(pid) = pid {
            signal_group(pid, libc::SIGKILL);
        }
        let _ = child.start_kill();
        let _ = child.wait().await;
    }
    #[cfg(unix)]
    if let Some(pid) = pid {
        signal_group(pid, libc::SIGKILL);
        wait_group_gone(pid).await;
    }
}

#[cfg(unix)]
fn signal_group(pid: u32, signal: libc::c_int) {
    // SAFETY: killpg only sends a signal; a stale or invalid group id fails with an errno we ignore.
    unsafe {
        libc::killpg(pid as libc::pid_t, signal);
    }
}

/// Termination barrier: a write is not finished until its whole process group is gone.
#[cfg(unix)]
async fn wait_group_gone(pid: u32) {
    loop {
        // SAFETY: signal 0 only probes for the group's existence.
        let gone = unsafe { libc::kill(-(pid as libc::pid_t), 0) } == -1;
        if gone {
            return;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Tier;

    fn git_available() -> bool {
        std::process::Command::new("git")
            .arg("--version")
            .output()
            .is_ok()
    }

    #[tokio::test]
    async fn folder_workspace_is_a_clean_not_a_repo_error() {
        if !git_available() {
            return;
        }
        let dir = tempfile::tempdir().unwrap();
        let runner = GitRunner::default();
        let err = runner
            .run(GitCommand::new(dir.path(), ["rev-parse", "--git-dir"]).tier(Tier::Interactive))
            .await
            .unwrap_err();
        assert!(matches!(err, GitError::NotARepo(_)), "{err:?}");
    }

    #[tokio::test]
    async fn missing_cwd_is_reported_without_spawning() {
        let runner = GitRunner::default();
        let err = runner
            .run(GitCommand::new("/definitely/not/here", ["status"]))
            .await
            .unwrap_err();
        assert!(matches!(err, GitError::MissingCwd(_)));
    }

    #[tokio::test]
    async fn missing_binary_maps_to_git_not_found() {
        let runner = GitRunner::default().with_program("orca-no-such-git");
        let err = runner
            .run(GitCommand::new(std::env::temp_dir(), ["status"]))
            .await
            .unwrap_err();
        assert!(matches!(err, GitError::GitNotFound), "{err:?}");
    }

    #[tokio::test]
    async fn non_local_host_is_refused_by_default_router() {
        let runner = GitRunner::default();
        let cmd = GitCommand::new(std::env::temp_dir(), ["status"]).host(HostTarget::Ssh {
            host_id: "h".into(),
        });
        assert!(matches!(
            runner.run(cmd).await,
            Err(GitError::HostUnavailable(_))
        ));
    }

    #[tokio::test]
    async fn output_cap_fails_or_truncates() {
        if !git_available() {
            return;
        }
        let runner = GitRunner::default();
        let cwd = std::env::temp_dir();
        let big = || GitCommand::new(&cwd, ["help", "-a"]).max_stdout(64);
        let err = runner.run(big()).await.unwrap_err();
        assert!(matches!(err, GitError::OutputTooLarge { .. }), "{err:?}");
        let out = runner.run(big().allow_truncated()).await.unwrap();
        assert!(out.truncated);
        assert_eq!(out.stdout.len(), 64);
    }

    #[tokio::test]
    async fn pre_cancelled_call_never_spawns() {
        let runner = GitRunner::default();
        let token = CancellationToken::new();
        token.cancel();
        let cmd = GitCommand::new(std::env::temp_dir(), ["status"]).cancel(token);
        assert!(matches!(runner.run(cmd).await, Err(GitError::Cancelled)));
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn cancel_kills_the_process_tree() {
        if !git_available() {
            return;
        }
        let dir = tempfile::tempdir().unwrap();
        let marker = dir.path().join("hook-pid");
        let runner = GitRunner::default();
        let script = "echo $$ > hook-pid; sleep 30";
        let token = CancellationToken::new();
        let cmd = GitCommand::new(dir.path(), ["-c", &format!("alias.slow=!{script}"), "slow"])
            .tier(Tier::Interactive)
            .cancel(token.clone());
        let call = tokio::spawn({
            let runner = Arc::new(runner);
            async move { runner.run(cmd).await }
        });
        for _ in 0..100 {
            if marker.exists() {
                break;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        token.cancel();
        let result = call.await.unwrap();
        assert!(matches!(result, Err(GitError::Cancelled)), "{result:?}");
        let pid: i32 = std::fs::read_to_string(&marker)
            .unwrap()
            .trim()
            .parse()
            .unwrap();
        // SAFETY: signal 0 only probes whether the pid exists.
        let alive = unsafe { libc::kill(pid, 0) } == 0;
        assert!(!alive, "shell child must die with the group");
    }
}
