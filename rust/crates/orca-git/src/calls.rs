//! Typed Phase 1 calls built on `GitRunner`. Every call is bounded (git-workflow scan rules).

use std::path::{Path, PathBuf};

use crate::admission::Tier;
use crate::command::GitCommand;
use crate::error::GitError;
use crate::parse::log::{LogItem, log_args, parse_log};
use crate::parse::refs::{BRANCH_REF_ARGS, BranchRef, parse_branch_refs};
use crate::parse::status::{StatusParser, parse_status};
use crate::parse::worktree::{WorktreeInfo, parse_worktree_list};
use crate::runner::GitRunner;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RepoInfo {
    pub git_dir: PathBuf,
    pub is_bare: bool,
    /// `None` for bare repositories.
    pub toplevel: Option<PathBuf>,
}

impl GitRunner {
    /// `Ok(None)` when `cwd` is a folder workspace (no repository above it).
    pub async fn discover(&self, cwd: &Path) -> Result<Option<RepoInfo>, GitError> {
        let probe = GitCommand::new(
            cwd,
            ["rev-parse", "--absolute-git-dir", "--is-bare-repository"],
        )
        .tier(Tier::Interactive);
        let out = match self.run(probe).await {
            Err(GitError::NotARepo(_)) => return Ok(None),
            other => other?.into_ok()?,
        };
        let text = out.stdout_lossy();
        let (path, bare) = text
            .strip_suffix('\n')
            .unwrap_or(&text)
            .rsplit_once('\n')
            .ok_or_else(|| {
                std::io::Error::new(std::io::ErrorKind::InvalidData, "missing git directory")
            })?;
        let git_dir = PathBuf::from(path);
        let is_bare = bare == "true";
        let toplevel = if is_bare {
            None
        } else {
            let top = self
                .run(GitCommand::new(cwd, ["rev-parse", "--show-toplevel"]).tier(Tier::Interactive))
                .await?;
            // Inside a .git directory there is no work tree; treat it like a bare repo.
            top.success().then(|| {
                let path = top.stdout_lossy();
                PathBuf::from(path.strip_suffix('\n').unwrap_or(&path))
            })
        };
        Ok(Some(RepoInfo {
            git_dir,
            is_bare: is_bare || toplevel.is_none(),
            toplevel,
        }))
    }

    /// `git status --porcelain=v2 -z --branch`. `untracked_all` adds `-uall` (slow on big repos).
    pub async fn status(
        &self,
        cwd: &Path,
        untracked_all: bool,
        entry_limit: usize,
        tier: Tier,
    ) -> Result<StatusParser, GitError> {
        let mut args = vec!["status", "--porcelain=v2", "-z", "--branch"];
        args.push(if untracked_all {
            "--untracked-files=all"
        } else {
            "--untracked-files=normal"
        });
        let mut parser = StatusParser::new();
        let mut full = false;
        let mut consume = |chunk: &[u8]| {
            if !full {
                full = parser.update(chunk, entry_limit);
            }
        };
        self.run_checked(
            GitCommand::new(cwd, args).tier(tier),
            || true,
            std::future::ready(true),
            Some(&mut consume),
        )
        .await?
        .into_ok()?;
        parser.finish();
        Ok(parser)
    }

    /// Worktree list; uses `-z` on Git 2.36+ and line mode on older Git.
    pub async fn worktree_list(
        &self,
        cwd: &Path,
        tier: Tier,
    ) -> Result<Vec<WorktreeInfo>, GitError> {
        let nul = self.version().await.is_some_and(|v| v.at_least(2, 36));
        let mut args = vec!["worktree", "list", "--porcelain"];
        if nul {
            args.push("-z");
        }
        let out = self
            .run(GitCommand::new(cwd, args).tier(tier))
            .await?
            .into_ok()?;
        Ok(parse_worktree_list(&out.stdout, nul))
    }

    pub async fn branch_refs_cli(
        &self,
        cwd: &Path,
        tier: Tier,
    ) -> Result<Vec<BranchRef>, GitError> {
        let out = self
            .run(GitCommand::new(cwd, BRANCH_REF_ARGS).tier(tier))
            .await?
            .into_ok()?;
        Ok(parse_branch_refs(&out.stdout_lossy()))
    }

    /// Commit metadata (no diffs), newest first, at most `max_count` commits.
    pub async fn log_cli(
        &self,
        cwd: &Path,
        max_count: usize,
        revision: Option<&str>,
        tier: Tier,
    ) -> Result<Vec<LogItem>, GitError> {
        if revision.is_some_and(|rev| rev.starts_with('-') || rev.is_empty()) {
            return Err(GitError::InvalidRevision);
        }
        let cmd = GitCommand::new(cwd, log_args(max_count, revision)).tier(tier);
        Ok(parse_log(&self.run(cmd).await?.into_ok()?.stdout))
    }
}

/// Parse a status output captured elsewhere (kept for callers that stream themselves).
pub fn status_from_bytes(stdout: &[u8]) -> StatusParser {
    parse_status(stdout)
}

#[cfg(test)]
mod tests {
    use std::process::Command;

    use super::*;

    fn git(dir: &Path, args: &[&str]) {
        let ok = Command::new("git")
            .args([
                "-c",
                "user.name=t",
                "-c",
                "user.email=t@e.x",
                "-c",
                "commit.gpgsign=false",
            ])
            .args(args)
            .current_dir(dir)
            .env("GIT_CONFIG_GLOBAL", dir.join("absent-global-config"))
            .status()
            .map(|s| s.success())
            .unwrap_or(false);
        assert!(ok, "git {args:?} failed");
    }

    fn have_git() -> bool {
        Command::new("git").arg("--version").output().is_ok()
    }

    #[tokio::test]
    async fn folder_workspace_discovers_as_none() {
        if !have_git() {
            return;
        }
        let dir = tempfile::tempdir().unwrap();
        assert_eq!(
            GitRunner::default().discover(dir.path()).await.unwrap(),
            None
        );
    }

    #[tokio::test]
    async fn log_uses_utf8_despite_repo_encoding() {
        if !have_git() {
            return;
        }
        let dir = tempfile::tempdir().unwrap();
        let cwd = dir.path();
        git(cwd, &["init", "-q"]);
        let body = "修复登录问题\n\n支持中文编码";
        let input = format!(
            "commit refs/heads/main\ncommitter 张伟 <zhangwei@example.test> 946684800 +0000\ndata {}\n{body}\n",
            body.len()
        );
        let runner = GitRunner::default();
        runner
            .run(
                GitCommand::new(cwd, ["fast-import", "--quiet"])
                    .write()
                    .stdin(input.into_bytes()),
            )
            .await
            .unwrap()
            .into_ok()
            .unwrap();
        git(cwd, &["symbolic-ref", "HEAD", "refs/heads/main"]);
        git(cwd, &["config", "i18n.logOutputEncoding", "GBK"]);
        let log = runner.log(cwd, 1, None, Tier::Status).await.unwrap();
        assert_eq!(log[0].author.as_deref(), Some("张伟"));
        assert_eq!(log[0].subject, "修复登录问题");
        assert_eq!(log[0].message, body);
    }

    #[tokio::test]
    async fn typed_calls_round_trip_on_a_real_repo() {
        if !have_git() {
            return;
        }
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path();
        git(p, &["init", "-q"]);
        git(p, &["symbolic-ref", "HEAD", "refs/heads/main"]);
        std::fs::write(p.join("a b.txt"), "x").unwrap();
        git(p, &["add", "."]);
        git(p, &["commit", "-q", "-m", "first\n\nbody"]);
        std::fs::write(p.join("a b.txt"), "y").unwrap();
        std::fs::write(p.join("new.txt"), "z").unwrap();
        git(p, &["branch", "side"]);

        let runner = GitRunner::default();
        let repo = runner.discover(p).await.unwrap().unwrap();
        assert!(!repo.is_bare);

        let status = runner.status(p, true, 0, Tier::Status).await.unwrap();
        let paths: Vec<_> = status.entries.iter().map(|e| e.path.as_str()).collect();
        assert_eq!(paths, ["a b.txt", "new.txt"]);
        assert_eq!(status.branch.branch.as_deref(), Some("refs/heads/main"));

        let refs = runner.branch_refs(p, Tier::Status).await.unwrap();
        let names: Vec<_> = refs.iter().map(|r| r.short_name().to_owned()).collect();
        assert!(names.contains(&"main".to_owned()) && names.contains(&"side".to_owned()));

        let log = runner.log(p, 10, None, Tier::Background).await.unwrap();
        assert_eq!(log.len(), 1);
        assert_eq!(log[0].subject, "first");

        let worktrees = runner.worktree_list(p, Tier::Status).await.unwrap();
        assert_eq!(worktrees.len(), 1);
        assert!(worktrees[0].is_main_worktree);
        assert_eq!(worktrees[0].branch, "refs/heads/main");
    }
}
