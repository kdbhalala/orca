//! What the local repository says about the checked-out branch. No network.

use std::path::Path;

use super::{RemoteRepo, parse_remote_url};
use crate::{GitCommand, GitError, GitRunner, Tier};

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Branch {
    pub name: String,
    /// The branch name on the head remote.
    pub head: String,
    pub head_oid: String,
    pub head_remote: String,
    /// Where the branch is pushed.
    pub head_repo: RemoteRepo,
    /// Repositories that may hold the review, most likely base first.
    pub candidates: Vec<RemoteRepo>,
    /// The head remote has every local commit.
    pub pushed: bool,
    /// Subject of the last commit, for a new review's title.
    pub subject: String,
}

#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
pub enum LocalError {
    #[error("This folder is not a Git repository.")]
    NotARepo,
    #[error("No branch is checked out.")]
    Detached,
    #[error("This repository has no remote on a Git host.")]
    NoRemote,
    #[error("Git could not read this repository.")]
    Git,
}

async fn git(runner: &GitRunner, root: &Path, args: &[&str]) -> Result<Option<String>, LocalError> {
    let out = runner
        .run(GitCommand::new(root, args.iter().copied()).tier(Tier::Status))
        .await
        .map_err(|e| match e {
            GitError::NotARepo(_) => LocalError::NotARepo,
            _ => LocalError::Git,
        })?;
    Ok(out.success().then(|| out.stdout_lossy().trim().to_owned()))
}

pub async fn read_branch(runner: &GitRunner, root: &Path) -> Result<Branch, LocalError> {
    git(runner, root, &["rev-parse", "--git-dir"])
        .await?
        .ok_or(LocalError::NotARepo)?;
    let name = git(
        runner,
        root,
        &["symbolic-ref", "--quiet", "--short", "HEAD"],
    )
    .await?
    .ok_or(LocalError::Detached)?;
    let head_oid = git(runner, root, &["rev-parse", "--verify", "--quiet", "HEAD"])
        .await?
        .ok_or(LocalError::Detached)?;
    let listing = git(runner, root, &["remote", "-v"])
        .await?
        .unwrap_or_default();
    let remotes: Vec<(&str, RemoteRepo)> = listing
        .lines()
        .filter_map(|line| {
            let (remote, rest) = line.split_once('\t')?;
            // Partial clones append ` [blob:none]`.
            let (url, _) = rest.split_once(" (fetch)")?;
            Some((remote, parse_remote_url(url)?))
        })
        .collect();
    let mut configured = Vec::new();
    for key in [
        format!("branch.{name}.pushRemote"),
        "remote.pushDefault".to_owned(),
        format!("branch.{name}.remote"),
    ] {
        configured.extend(git(runner, root, &["config", "--get", &key]).await?);
    }
    let find = |wanted: &str| remotes.iter().find(|(remote, _)| *remote == wanted);
    let (head_remote, head_repo) = configured
        .iter()
        .find_map(|r| find(r))
        .or_else(|| find("origin"))
        .or_else(|| remotes.first())
        .ok_or(LocalError::NoRemote)?;
    let tracked = git(
        runner,
        root,
        &["config", "--get", &format!("branch.{name}.merge")],
    )
    .await?;
    let tracked_remote = git(
        runner,
        root,
        &["config", "--get", &format!("branch.{name}.remote")],
    )
    .await?;
    // A tracked name counts only on the head remote: a branch cut from `upstream/main` is not `main`.
    // Nor is one that tracks the default branch: it was cut from there.
    let default = git(
        runner,
        root,
        &[
            "symbolic-ref",
            "--quiet",
            &format!("refs/remotes/{head_remote}/HEAD"),
        ],
    )
    .await?
    .and_then(|r| {
        r.strip_prefix(&format!("refs/remotes/{head_remote}/"))
            .map(str::to_owned)
    });
    let head = tracked
        .as_deref()
        .filter(|_| tracked_remote.as_deref() == Some(*head_remote))
        .and_then(|r| r.strip_prefix("refs/heads/"))
        .filter(|r| Some(*r) != default.as_deref() && !matches!(*r, "main" | "master"))
        .unwrap_or(&name)
        .to_owned();
    let tracking = format!("refs/remotes/{head_remote}/{head}");
    let pushed = git(
        runner,
        root,
        &["rev-list", "--count", &format!("{tracking}..HEAD"), "--"],
    )
    .await?
    .is_some_and(|ahead| ahead == "0");
    let subject = git(runner, root, &["log", "-1", "--format=%s"])
        .await?
        .unwrap_or_default();
    let mut candidates: Vec<RemoteRepo> = Vec::new();
    for repo in find("upstream")
        .into_iter()
        .map(|(_, repo)| repo)
        .chain([head_repo])
    {
        if repo.host == head_repo.host && !candidates.contains(repo) {
            candidates.push(repo.clone());
        }
    }
    Ok(Branch {
        head_remote: (*head_remote).to_owned(),
        head_repo: head_repo.clone(),
        name,
        head,
        head_oid,
        candidates,
        pushed,
        subject,
    })
}
