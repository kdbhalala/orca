//! Conservative local-only reads. None means retry through Git.
use crate::{
    GitCommand, GitError, GitRunner, Tier,
    parse::{
        log::{LogItem, parse_log},
        refs::BranchRef,
    },
};
use gix::bstr::ByteSlice;
use std::{collections::HashMap, path::Path};

fn open(path: &Path) -> Option<gix::Repository> {
    #[cfg(windows)]
    if path.to_string_lossy().starts_with(r"\") {
        return None;
    }
    let dir = path.join(".git");
    if !dir.symlink_metadata().ok()?.is_dir()
        || [
            "annex",
            "refs/heads/git-annex",
            "info/sparse-checkout",
            "info/grafts",
            "objects/info/alternates",
            "config.worktree",
            "shallow",
            "commondir",
        ]
        .iter()
        .any(|p| dir.join(p).try_exists().unwrap_or(true))
        || [
            "GIT_DIR",
            "GIT_WORK_TREE",
            "GIT_CONFIG_COUNT",
            "GIT_CONFIG_PARAMETERS",
            "GIT_OBJECT_DIRECTORY",
            "GIT_NAMESPACE",
        ]
        .iter()
        .any(|k| std::env::var_os(k).is_some())
    {
        return None;
    }
    let repo = gix::open(path).ok()?;
    if repo
        .try_find_reference("refs/heads/git-annex")
        .ok()?
        .is_some()
    {
        return None;
    }
    let cfg = repo.config_snapshot();
    if repo.is_bare()
        || cfg.plumbing().sections().any(|s| {
            matches!(
                s.header().name().to_ascii_lowercase().as_slice(),
                b"extensions" | b"includeif" | b"annex" | b"mailmap" | b"include"
            )
        })
        || [
            "core.sparseCheckout",
            "core.worktree",
            "core.fsmonitor",
            "core.alternateRefsCommand",
            "log.excludeDecoration",
            "log.showSignature",
            "core.useReplaceRefs",
        ]
        .iter()
        .any(|k| cfg.string(*k).is_some())
    {
        return None;
    }
    Some(repo)
}

fn branches(repo: &gix::Repository) -> Option<Vec<BranchRef>> {
    let mut out = Vec::new();
    let mut times = HashMap::new();
    let mut bytes = 0;
    for r in repo.references().ok()?.all().ok()? {
        let r = r.ok()?;
        let name = r.name().as_bstr().to_str().ok()?;
        if name.starts_with("refs/replace/") {
            return None;
        }
        if !name.starts_with("refs/heads/") && !name.starts_with("refs/remotes/") {
            continue;
        }
        bytes += name.len() + 80;
        if bytes > crate::DEFAULT_MAX_BUFFER {
            return None;
        }
        let id = r.try_id()?;
        let timestamp = match times.get(&id.detach()) {
            Some(t) => *t,
            None => {
                let t = u64::try_from(
                    id.object()
                        .ok()?
                        .try_into_commit()
                        .ok()?
                        .time()
                        .ok()?
                        .seconds,
                )
                .ok()?
                .checked_mul(1000)?;
                times.insert(id.detach(), t);
                t
            }
        };
        out.push(BranchRef {
            ref_name: name.into(),
            oid: id.to_string(),
            committed_at_ms: timestamp,
            symref: String::new(),
        });
    }
    out.sort_unstable_by(|a, b| {
        b.committed_at_ms
            .cmp(&a.committed_at_ms)
            .then(a.ref_name.cmp(&b.ref_name))
    });
    Some(out)
}

fn history(repo: &gix::Repository, count: usize) -> Option<Vec<LogItem>> {
    if count > 256 || repo.workdir()?.join(".mailmap").try_exists().ok()? {
        return None;
    }
    let mut refs = HashMap::<_, Vec<String>>::new();
    for (i, r) in repo.references().ok()?.all().ok()?.enumerate() {
        let r = r.ok()?;
        let name = r.name().as_bstr().to_str().ok()?;
        if i >= 256 || !(name.starts_with("refs/heads/") || name.starts_with("refs/remotes/")) {
            return None;
        }
        refs.entry(r.try_id()?.detach())
            .or_default()
            .push(name.into());
    }
    let mut id = repo.head_id().ok()?.detach();
    let mut data = String::new();
    for _ in 0..count {
        let c = repo.find_commit(id).ok()?;
        let decoded = c.decode().ok()?;
        if decoded.encoding.is_some()
            || decoded.parents.len() > 1
            || data.len() + c.data.len() > crate::DEFAULT_MAX_BUFFER
        {
            return None;
        }
        let a = c.author().ok()?;
        let author = a.name.to_str().ok()?;
        let email = a.email.to_str().ok()?;
        let time = a.time().ok()?.seconds;
        let parent = c.parent_ids().next();
        let parents = parent.map(|p| p.to_string()).unwrap_or_default();
        let decorations = refs.remove(&id).unwrap_or_default().join("\x1f");
        let msg = c.message_raw().ok()?.to_str().ok()?;
        if msg.contains('\0') {
            return None;
        }
        data.push_str(&format!(
            "{id}\n{author}\n{email}\n{time}\n{time}\n{parents}\n{decorations}\n\n{msg}\0"
        ));
        let Some(next) = parent else { break };
        id = next.detach();
    }
    Some(parse_log(data.as_bytes()))
}

impl GitRunner {
    async fn local_read<T: Send + 'static>(
        &self,
        path: &Path,
        tier: Tier,
        read: impl FnOnce(&gix::Repository) -> Option<T> + Send + 'static,
    ) -> Option<T> {
        if !self.native_reads() {
            return None;
        }
        let permit = self.admission().acquire(tier).await;
        let path = path.to_owned();
        tokio::task::spawn_blocking(move || {
            let _permit = permit;
            read(&open(&path)?)
        })
        .await
        .ok()?
    }
    pub async fn head_oid(&self, path: &Path, tier: Tier) -> Result<String, GitError> {
        if let Some(id) = self
            .local_read(path, tier, |r| Some(r.head_id().ok()?.to_string()))
            .await
        {
            return Ok(id);
        }
        Ok(self
            .run(GitCommand::new(path, ["rev-parse", "--verify", "HEAD"]).tier(tier))
            .await?
            .into_ok()?
            .stdout_lossy()
            .trim()
            .into())
    }
    pub async fn branch_refs(&self, path: &Path, tier: Tier) -> Result<Vec<BranchRef>, GitError> {
        if let Some(v) = self.local_read(path, tier, branches).await {
            return Ok(v);
        }
        self.branch_refs_cli(path, tier).await
    }
    pub async fn log(
        &self,
        path: &Path,
        count: usize,
        revision: Option<&str>,
        tier: Tier,
    ) -> Result<Vec<LogItem>, GitError> {
        if revision.is_none_or(|r| r == "HEAD")
            && let Some(v) = self
                .local_read(path, tier, move |r| history(r, count))
                .await
        {
            return Ok(v);
        }
        self.log_cli(path, count, revision, tier).await
    }
}
