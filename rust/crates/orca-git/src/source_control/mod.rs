//! Mutations execute on the repository host, including in guest daemons.
pub mod conflict;
pub mod diff;
pub mod hooks;
pub mod operation;
use crate::{GitCommand, GitError, GitOutput, GitRunner, HostTarget, Tier};
use std::path::Path;
use tokio_util::sync::CancellationToken;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Failure {
    Conflict,
    Authentication,
    Rejected,
    Locked,
    Signing,
    Empty,
    Stale,
    Network,
    Other,
}
#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error(transparent)]
    Runner(#[from] GitError),
    #[error("invalid input or operation state: {0}")]
    Invalid(&'static str),
    #[error("git exited with {code:?} ({kind:?}): {message}")]
    Exit {
        code: Option<i32>,
        kind: Failure,
        message: String,
    },
}
fn checked(out: GitOutput) -> Result<GitOutput, Error> {
    if out.success() {
        return Ok(out);
    }
    let message = [out.stderr_lossy(), out.stdout_lossy()]
        .join("\n")
        .trim()
        .to_owned();
    let low = message.to_ascii_lowercase();
    let has = |keys: &[&str]| keys.iter().any(|k| low.contains(k));
    let kind = if has(&[
        "authentication failed",
        "permission denied",
        "could not read username",
    ]) {
        Failure::Authentication
    } else if has(&["failed to sign", "signing failed", "gpg failed"]) {
        Failure::Signing
    } else if has(&["index.lock", "cannot lock ref", "another git process"]) {
        Failure::Locked
    } else if has(&["conflict", "unmerged", "resolve your current index"]) {
        Failure::Conflict
    } else if has(&[
        "non-fast-forward",
        "[rejected]",
        "remote rejected",
        "not possible to fast-forward",
    ]) {
        Failure::Rejected
    } else if has(&[
        "nothing to commit",
        "no changes added",
        "nothing added",
        "no local changes",
    ]) {
        Failure::Empty
    } else if has(&["patch failed", "does not apply", "does not match index"]) {
        Failure::Stale
    } else if has(&[
        "could not resolve",
        "couldn't connect",
        "connection timed out",
    ]) {
        Failure::Network
    } else {
        Failure::Other
    };
    Err(Error::Exit {
        code: out.code,
        kind,
        message,
    })
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Operation {
    Merge,
    Rebase,
    CherryPick,
    Revert,
}
impl Operation {
    pub fn name(self) -> &'static str {
        match self {
            Self::Merge => "merge",
            Self::Rebase => "rebase",
            Self::CherryPick => "cherry-pick",
            Self::Revert => "revert",
        }
    }
}
pub enum Resolution {
    Ours,
    Theirs,
    Keep,
    Delete,
}
pub enum Stash {
    Save { message: String, untracked: bool },
    List,
    Apply(u32),
    Pop(u32),
    Drop(u32),
}
pub enum Action<'a> {
    Commit {
        message: &'a str,
        amend: bool,
    },
    Push,
    /// Pushes a local branch to the same name and tracks it, so it never writes to a branch it
    /// merely tracks, whatever is checked out by now.
    Publish {
        remote: &'a str,
        branch: &'a str,
    },
    Pull {
        rebase: bool,
    },
    Fetch,
    Rebase(&'a str),
    Revert(&'a str),
    CherryPick(&'a str),
    Continue(Operation),
    Abort(Operation),
    Stash(Stash),
}
pub struct SourceControl<'a> {
    runner: &'a GitRunner,
    root: &'a Path,
    host: HostTarget,
    cancel: CancellationToken,
    writes: tokio::sync::Mutex<()>,
}
impl<'a> SourceControl<'a> {
    pub fn new(runner: &'a GitRunner, root: &'a Path) -> Self {
        Self {
            runner,
            root,
            host: HostTarget::Local,
            cancel: CancellationToken::new(),
            writes: Default::default(),
        }
    }
    pub fn host(mut self, host: HostTarget) -> Self {
        self.host = host;
        self
    }
    pub fn cancel(mut self, token: CancellationToken) -> Self {
        self.cancel = token;
        self
    }
    fn cmd(&self, args: &[&str]) -> GitCommand {
        GitCommand::new(self.root, args.iter().copied())
            .tier(Tier::Interactive)
            .host(self.host.clone())
            .cancel(self.cancel.clone())
    }
    async fn check_root(&self) -> Result<(), Error> {
        if self.host == HostTarget::Local
            && !tokio::fs::try_exists(self.root.join(".git"))
                .await
                .map_err(GitError::Io)?
        {
            return Err(GitError::NotARepo(self.root.to_owned()).into());
        }
        Ok(())
    }
    async fn run(&self, cmd: GitCommand) -> Result<GitOutput, Error> {
        self.check_root().await?;
        checked(self.runner.run(cmd).await?)
    }
    fn path(&self, path: &str) -> Result<String, Error> {
        let p = if matches!(self.host, HostTarget::Wsl { .. })
            || (cfg!(windows) && self.host == HostTarget::Local)
        {
            path.replace('\\', "/")
        } else {
            path.to_owned()
        };
        if p.contains('\0')
            || p.split('/')
                .any(|s| s.is_empty() || s == "." || s == ".." || s.eq_ignore_ascii_case(".git"))
        {
            return Err(Error::Invalid("expected a repository-relative path"));
        }
        Ok(format!(":(literal){p}"))
    }
    pub async fn files(&self, paths: &[&str], stage: bool) -> Result<(), Error> {
        if paths.is_empty() {
            return Err(Error::Invalid("empty path list"));
        }
        let _guard = self.writes.lock().await;
        let mut input = vec![];
        for path in paths {
            input.extend(self.path(path)?.bytes());
            input.push(0)
        }
        self.run(
            self.cmd(&[
                if stage { "add" } else { "reset" },
                "--pathspec-from-file=-",
                "--pathspec-file-nul",
            ])
            .stdin(input)
            .write(),
        )
        .await?;
        Ok(())
    }
    pub async fn diff(
        &self,
        path: Option<&str>,
        staged: bool,
        limits: diff::Limits,
    ) -> Result<diff::Diff, Error> {
        self.check_root().await?;
        let mut cmd = self.cmd(&[
            "diff",
            "--no-ext-diff",
            "--no-textconv",
            "--no-color",
            "--src-prefix=a/",
            "--dst-prefix=b/",
            "--no-renames",
            "--unified=3",
        ]);
        if staged {
            cmd.args.push("--cached".into())
        }
        cmd.args.push("--".into());
        if let Some(path) = path {
            cmd.args.push(self.path(path)?.into())
        }
        let mut parser = diff::Parser::new(limits);
        let stop = self.cancel.child_token();
        let mut feed = |part: &[u8]| {
            parser.feed(part);
            if parser.full() {
                stop.cancel()
            }
        };
        let result = self
            .runner
            .run_checked(
                cmd.cancel(stop.clone()).allow_truncated(),
                || true,
                std::future::ready(true),
                Some(&mut feed),
            )
            .await;
        match result {
            Err(GitError::Cancelled) if parser.full() && !self.cancel.is_cancelled() => {}
            other => {
                checked(other?)?;
            }
        }
        Ok(parser.finish())
    }
    pub async fn hunk(
        &self,
        diff: &diff::Diff,
        file: usize,
        hunk: usize,
        stage: bool,
    ) -> Result<(), Error> {
        let patch = diff
            .patch(file, hunk)
            .ok_or(Error::Invalid("incomplete or binary hunk"))?;
        let _guard = self.writes.lock().await;
        let mut cmd = self.cmd(&["apply", "--cached", "--whitespace=nowarn"]);
        if !stage {
            cmd.args.push("--reverse".into())
        }
        self.run(cmd.write().stdin(patch)).await?;
        Ok(())
    }
    pub async fn resolve(&self, path: &str, resolution: Resolution) -> Result<(), Error> {
        let _guard = self.writes.lock().await;
        let p = self.path(path)?;
        let expected = p
            .strip_prefix(":(literal)")
            .ok_or(Error::Invalid("expected literal path"))?;
        let stages = self
            .run(self.cmd(&["ls-files", "-u", "-z", "--", &p]))
            .await?;
        if stages.stdout.is_empty()
            || stages
                .stdout
                .split(|b| *b == 0)
                .filter(|s| !s.is_empty())
                .any(|entry| entry.splitn(2, |b| *b == b'\t').nth(1) != Some(expected.as_bytes()))
        {
            return Err(Error::Invalid("path has no conflict"));
        }
        match resolution {
            Resolution::Delete => {
                self.run(self.cmd(&["rm", "-f", "--", &p]).write()).await?;
                return Ok(());
            }
            Resolution::Keep => {}
            Resolution::Ours | Resolution::Theirs => {
                let side = if matches!(resolution, Resolution::Ours) {
                    "--ours"
                } else {
                    "--theirs"
                };
                self.run(self.cmd(&["checkout", side, "--", &p]).write())
                    .await?;
            }
        }
        self.run(self.cmd(&["add", "--", &p]).write()).await?;
        Ok(())
    }
    pub async fn execute(&self, action: Action<'_>) -> Result<GitOutput, Error> {
        let _guard = self.writes.lock().await;
        let revision = |s: &str| {
            if s.is_empty() || s.starts_with('-') || s.contains('\0') {
                Err(Error::Invalid("invalid revision"))
            } else {
                Ok(())
            }
        };
        let cmd = match action {
            Action::Commit { message, amend } => {
                if self.host == HostTarget::Local {
                    let repo = self
                        .runner
                        .discover(self.root)
                        .await?
                        .ok_or_else(|| GitError::NotARepo(self.root.into()))?;
                    if tokio::fs::try_exists(repo.git_dir.join("rebase-apply/applying"))
                        .await
                        .map_err(GitError::Io)?
                    {
                        return Err(Error::Invalid("git am in progress"));
                    }
                }
                let mut cmd = self
                    .cmd(&["commit", "-F", "-"])
                    .stdin(message.as_bytes().to_vec());
                if amend {
                    cmd.args.push("--amend".into())
                }
                cmd
            }
            Action::Push => self.cmd(&["push"]),
            Action::Publish { remote, branch } => {
                revision(remote)?;
                revision(branch)?;
                self.cmd(&[
                    "push",
                    "--set-upstream",
                    "--",
                    remote,
                    &format!("refs/heads/{branch}:refs/heads/{branch}"),
                ])
            }
            Action::Pull { rebase } => {
                self.cmd(&["pull", if rebase { "--rebase" } else { "--ff-only" }])
            }
            Action::Fetch => self.cmd(&["fetch"]),
            Action::Rebase(s) => {
                revision(s)?;
                self.cmd(&["rebase", s])
            }
            Action::Revert(s) | Action::CherryPick(s) => {
                revision(s)?;
                let oid = self
                    .run(self.cmd(&["rev-parse", "--verify", &format!("{s}^{{commit}}")]))
                    .await?
                    .stdout_lossy();
                if matches!(action, Action::Revert(_)) {
                    self.cmd(&["revert", "--no-edit", oid.trim()])
                } else {
                    self.cmd(&["cherry-pick", oid.trim()])
                }
            }
            // Today's "complete merge": no editor, and comment lines are stripped.
            Action::Continue(Operation::Merge) => {
                self.cmd(&["commit", "--no-edit", "--cleanup=strip"])
            }
            Action::Continue(op) => self.cmd(&["-c", "core.editor=true", op.name(), "--continue"]),
            Action::Abort(op) => self.cmd(&[op.name(), "--abort"]),
            Action::Stash(stash) => match stash {
                Stash::Save { message, untracked } => {
                    let mut cmd = self.cmd(&["stash", "push", "-m", &message]);
                    if untracked {
                        cmd.args.push("-u".into())
                    }
                    cmd
                }
                Stash::List => {
                    return self
                        .run(self.cmd(&["stash", "list", "--max-count=200", "-z"]))
                        .await;
                }
                Stash::Apply(i) | Stash::Pop(i) | Stash::Drop(i) => {
                    let verb = match stash {
                        Stash::Apply(_) => "apply",
                        Stash::Pop(_) => "pop",
                        _ => "drop",
                    };
                    self.cmd(&["stash", verb, &format!("stash@{{{i}}}")])
                }
            },
        };
        self.run(cmd.write()).await
    }
}

#[cfg(test)]
mod tests;
