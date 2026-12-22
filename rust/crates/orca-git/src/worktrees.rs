//! Local worktree operations. Only construct a catalog for an explicitly Git-backed workspace.
use crate::{
    GitCommand, GitError, GitRunner, Tier,
    parse::{refs::is_safe_ref_name, worktree::WorktreeInfo},
};
use std::{
    ffi::OsString,
    io,
    path::{Path, PathBuf},
};
use tokio::{fs, sync::Semaphore};
use unicode_normalization::{UnicodeNormalization, char::is_combining_mark};

static DELETES: Semaphore = Semaphore::const_new(2);
fn invalid(reason: &str) -> GitError {
    io::Error::new(io::ErrorKind::InvalidInput, reason).into()
}

fn segment(name: &str) -> String {
    let mut out = String::new();
    for c in name.trim().stream_safe().nfc() {
        if is_combining_mark(c) {
            if !out.is_empty() && !out.ends_with(['.', '_', '-']) {
                out.push(c)
            }
        } else if c.is_alphanumeric() || c == '_' {
            out.push(c)
        } else if c == '.' {
            if !out.ends_with('.') {
                out.push(c)
            }
        } else if !out.ends_with('-') {
            out.push('-')
        }
    }
    let value = out.trim_matches(['.', '-']);
    if cfg!(windows) {
        let stem = value
            .split('.')
            .next()
            .unwrap_or_default()
            .to_ascii_uppercase();
        if matches!(stem.as_str(), "CON" | "AUX" | "NUL" | "PRN")
            || ((stem.starts_with("COM") || stem.starts_with("LPT"))
                && stem.len() == 4
                && stem.as_bytes()[3].is_ascii_digit())
        {
            return format!("_{value}");
        }
    }
    value.into()
}

pub fn names(input: &str, prefix: Option<&str>) -> Result<(String, String), GitError> {
    let input = crate::emoji::expand(input);
    let dir = segment(&input);
    let mut branch = input
        .split('/')
        .map(segment)
        .filter(|s| !s.is_empty())
        .map(|s| {
            if let Some(base) = s.strip_suffix(".lock") {
                format!("{}-lock", base.trim_end_matches('-'))
            } else {
                s
            }
        })
        .collect::<Vec<_>>()
        .join("/");
    if dir.is_empty() || branch.is_empty() {
        return Err(invalid("empty worktree name"));
    }
    if let Some(prefix) = prefix
        .map(|p| {
            p.trim()
                .split('/')
                .filter(|part| !part.is_empty())
                .collect::<Vec<_>>()
                .join("/")
        })
        .filter(|s| !s.is_empty())
    {
        branch = format!("{prefix}/{branch}");
    }
    if !is_safe_ref_name(&branch) {
        return Err(GitError::InvalidRevision);
    }
    Ok((dir, branch))
}

pub struct Worktrees<'a> {
    runner: &'a GitRunner,
    root: PathBuf,
    refresh: tokio::sync::Mutex<std::sync::Weak<tokio::sync::OnceCell<Vec<WorktreeInfo>>>>,
}

#[derive(Debug, PartialEq, Eq)]
pub enum CopyMode {
    Cloned,
    Copied,
}

/// A trusted, private, locked checkout managed by Orca.
pub struct Template<'a> {
    pub path: &'a Path,
    pub helper: &'a Path,
}

impl<'a> Worktrees<'a> {
    /// Folder workspaces pass None, even when nested inside another repository.
    pub async fn open(
        runner: &'a GitRunner,
        git_root: Option<&Path>,
    ) -> Result<Option<Self>, GitError> {
        let Some(root) = git_root else {
            return Ok(None);
        };
        if !fs::try_exists(root.join(".git")).await? {
            return Ok(None);
        }
        let root = fs::canonicalize(root).await?;
        let Some(top) = runner.discover(&root).await?.and_then(|r| r.toplevel) else {
            return Ok(None);
        };
        if fs::canonicalize(top).await? != root {
            return Ok(None);
        }
        Ok(Some(Self {
            runner,
            root,
            refresh: Default::default(),
        }))
    }
    pub async fn list(&self) -> Result<Vec<WorktreeInfo>, GitError> {
        let scan = {
            let mut active = self.refresh.lock().await;
            if let Some(scan) = active.upgrade().filter(|scan| !scan.initialized()) {
                scan
            } else {
                let scan = std::sync::Arc::new(tokio::sync::OnceCell::new());
                *active = std::sync::Arc::downgrade(&scan);
                scan
            }
        };
        scan.get_or_try_init(|| self.runner.worktree_list(&self.root, Tier::Status))
            .await
            .cloned()
    }
    pub async fn base(&self, base: &str) -> Result<String, GitError> {
        let base = base.trim();
        if !is_safe_ref_name(base) {
            return Err(GitError::InvalidRevision);
        }
        let mut candidates = vec![];
        if !base.starts_with("refs/")
            && !([40, 64].contains(&base.len()) && base.bytes().all(|c| c.is_ascii_hexdigit()))
        {
            if base.contains('/') {
                candidates.push(format!("refs/remotes/{base}"))
            }
            candidates.push(format!("refs/heads/{base}"));
        }
        candidates.push(base.to_owned());
        for name in candidates {
            let rev = format!("{name}^{{commit}}");
            let out = self
                .runner
                .run(GitCommand::new(
                    &self.root,
                    ["rev-parse", "--verify", "--quiet", &rev],
                ))
                .await?;
            if out.success() {
                return Ok(out.stdout_lossy().trim().into());
            }
        }
        Err(GitError::InvalidRevision)
    }
    async fn write(&self, args: Vec<OsString>) -> Result<(), GitError> {
        self.runner
            .run(
                GitCommand::new(&self.root, args)
                    .tier(Tier::Checkout)
                    .write(),
            )
            .await?
            .into_ok()?;
        Ok(())
    }
    pub async fn create(
        &self,
        parent: &Path,
        name: &str,
        prefix: Option<&str>,
        base: &str,
    ) -> Result<PathBuf, GitError> {
        self.create_with_template(parent, name, prefix, base, None)
            .await
            .map(|v| v.0)
    }

    pub async fn create_with_template(
        &self,
        parent: &Path,
        name: &str,
        prefix: Option<&str>,
        base: &str,
        template: Option<Template<'_>>,
    ) -> Result<(PathBuf, CopyMode), GitError> {
        let (folder, branch) = names(name, prefix)?;
        let dst = fs::canonicalize(parent).await?.join(folder);
        if dst.starts_with(&self.root)
            || !matches!(fs::symlink_metadata(&dst).await, Err(e) if e.kind()==io::ErrorKind::NotFound)
        {
            return Err(invalid("expected a new path outside the repository"));
        }
        self.runner
            .run(GitCommand::new(
                &self.root,
                ["check-ref-format", &format!("refs/heads/{branch}")],
            ))
            .await?
            .into_ok()?;
        let oid = self.base(base).await?;
        let mut args = vec![
            "worktree".into(),
            "add".into(),
            "-b".into(),
            branch.into(),
            "--".into(),
            dst.clone().into(),
            oid.clone().into(),
        ];
        if let Some(t) = template
            && self.can_clone(&t, &oid).await
        {
            args.splice(2..2, ["--lock".into(), "--no-checkout".into()]);
            self.write(args).await?;
            let mode = self.materialize(&t, &dst, oid.len() / 2).await?;
            self.write(vec![
                "worktree".into(),
                "unlock".into(),
                "--".into(),
                dst.clone().into(),
            ])
            .await?;
            return Ok((dst, mode));
        }
        self.write(args).await?;
        Ok((dst, CopyMode::Copied))
    }

    async fn can_clone(&self, t: &Template<'_>, oid: &str) -> bool {
        if !cfg!(any(target_os = "macos", target_os = "linux"))
            || !t.helper.is_absolute()
            || !t.helper.is_file()
            || !t.path.is_absolute()
            || !self
                .runner
                .version()
                .await
                .is_some_and(|v| v.at_least(2, 32))
        {
            return false;
        }
        let Ok(items) = self.runner.worktree_list(&self.root, Tier::Checkout).await else {
            return false;
        };
        if !items.iter().any(|w| {
            !w.is_main_worktree
                && w.locked
                && !w.prunable
                && w.head == oid
                && Path::new(&w.path) == t.path
        }) {
            return false;
        }
        self.runner
            .run(
                GitCommand::new(
                    t.path,
                    [
                        "status",
                        "--porcelain=v2",
                        "-z",
                        "--ignored",
                        "--untracked-files=all",
                    ],
                )
                .max_stdout(1),
            )
            .await
            .is_ok_and(|o| o.success() && o.stdout.is_empty())
    }

    // Keep registration locked until the native helper publishes a complete tree and index.
    async fn materialize(
        &self,
        t: &Template<'_>,
        dst: &Path,
        hash_len: usize,
    ) -> Result<CopyMode, GitError> {
        let mut indexes = Vec::new();
        for path in [t.path, dst] {
            let info = self
                .runner
                .discover(path)
                .await?
                .ok_or_else(|| GitError::NotARepo(path.into()))?;
            indexes.push(info.git_dir.join("index"));
        }
        let marker = dst.join(".git");
        let content = fs::read_to_string(&marker).await?;
        let _slot = self.runner.admission().acquire(Tier::Checkout).await;
        fs::remove_file(&marker).await?;
        if let Err(err) = fs::remove_dir(dst).await {
            restore_marker(&marker, &content).await?;
            return Err(err.into());
        }
        let result = tokio::process::Command::new(t.helper)
            .arg("clone-worktree")
            .arg(t.path)
            .arg(dst)
            .arg(&content)
            .args(indexes)
            .arg("--hash-len")
            .arg(hash_len.to_string())
            .kill_on_drop(true)
            .output()
            .await;
        drop(_slot);
        if result.is_ok_and(|out| out.status.success()) {
            return Ok(CopyMode::Cloned);
        }
        fs::create_dir(dst).await?;
        restore_marker(&marker, &content).await?;
        for args in [["read-tree", "HEAD"], ["checkout-index", "--all"]] {
            self.runner
                .run(GitCommand::new(dst, args).tier(Tier::Checkout).write())
                .await?
                .into_ok()?;
        }
        Ok(CopyMode::Copied)
    }
    async fn linked(&self, path: &Path) -> Result<PathBuf, GitError> {
        let path = fs::canonicalize(path).await?;
        // Destructive operations must not reuse a scan started before the request.
        for item in self
            .runner
            .worktree_list(&self.root, Tier::Interactive)
            .await?
        {
            if !item.is_main_worktree
                && !item.is_bare
                && !item.prunable
                && !item.locked
                && path != self.root
                && fs::canonicalize(item.path).await.is_ok_and(|p| p == path)
            {
                return Ok(path);
            }
        }
        Err(invalid("expected an unlocked linked worktree"))
    }
    /// Apply cone-mode sparse checkout to an unlocked linked worktree.
    pub async fn sparse_checkout(&self, path: &Path, dirs: &[&str]) -> Result<(), GitError> {
        let path = self.linked(path).await?;
        if dirs.is_empty()
            || dirs.iter().any(|dir| {
                dir.is_empty()
                    || dir.contains(['\\', '\n', '\r', ':'])
                    || dir.split('/').any(|part| {
                        matches!(part, "" | "." | "..") || part.eq_ignore_ascii_case(".git")
                    })
            })
        {
            return Err(invalid("expected repository-relative sparse directories"));
        }
        for cmd in [
            GitCommand::new(&path, ["sparse-checkout", "init", "--cone"]),
            GitCommand::new(&path, ["sparse-checkout", "set", "--stdin"])
                .stdin(format!("{}\n", dirs.join("\n")).into_bytes()),
        ] {
            self.runner
                .run(cmd.write().tier(Tier::Checkout))
                .await?
                .into_ok()?;
        }
        Ok(())
    }
    /// Caller must release watchers first. Git refuses dirty worktrees and retains the branch.
    pub async fn remove(&self, path: &Path) -> Result<(), GitError> {
        let _slot = DELETES.acquire().await.map_err(io::Error::other)?;
        let path = self.linked(path).await?;
        let git_dir = self
            .runner
            .discover(&path)
            .await?
            .ok_or_else(|| GitError::NotARepo(path.clone()))?
            .git_dir;
        if fs::try_exists(git_dir.join("index.lock")).await? {
            return Err(invalid("index locked"));
        }
        self.write(vec![
            "worktree".into(),
            "remove".into(),
            "--".into(),
            path.into(),
        ])
        .await
    }
    pub async fn prune(&self) -> Result<(), GitError> {
        self.write(vec![
            "worktree".into(),
            "prune".into(),
            "--expire=now".into(),
        ])
        .await
    }
    /// Copy one ignored build directory. The helper must be a trusted Orca binary.
    pub async fn seed(
        &self,
        path: &Path,
        folder: &str,
        helper: Option<&Path>,
    ) -> Result<CopyMode, GitError> {
        if folder.is_empty()
            || folder.contains(['/', '\\', ':'])
            || folder == "."
            || folder == ".."
            || folder.eq_ignore_ascii_case(".git")
            || folder.ends_with(['.', ' '])
        {
            return Err(invalid("invalid seed directory"));
        }
        let _permit = self.runner.admission().acquire(Tier::Checkout).await;
        let dst = self.linked(path).await?;
        for root in [&self.root, &dst] {
            self.runner
                .run(GitCommand::new(
                    root,
                    ["check-ignore", "-q", "--", &format!("{folder}/")],
                ))
                .await?
                .into_ok()?;
        }
        let src = self.root.join(folder);
        let dst = dst.join(folder);
        if !fs::symlink_metadata(&src).await?.is_dir() {
            return Err(invalid("expected a real directory"));
        }
        #[cfg(any(target_os = "macos", target_os = "linux"))]
        if let Some(bin) = helper {
            if !bin.is_absolute() {
                return Err(invalid("expected an absolute helper path"));
            }
            match tokio::process::Command::new(bin)
                .arg("clone-tree")
                .arg(&src)
                .arg(&dst)
                .kill_on_drop(true)
                .output()
                .await
            {
                Ok(out) if out.status.success() => return Ok(CopyMode::Cloned),
                Ok(out) if out.status.code() == Some(10) => {}
                Err(e) if e.kind() == io::ErrorKind::NotFound => {}
                Err(e) => return Err(e.into()),
                _ => return Err(invalid("clone helper refused destination")),
            }
        }
        #[cfg(not(any(target_os = "macos", target_os = "linux")))]
        let _ = helper;
        tokio::task::spawn_blocking(move || copy_tree(&src, &dst))
            .await
            .map_err(io::Error::other)??;
        Ok(CopyMode::Copied)
    }
}

fn copy_tree(src: &Path, dst: &Path) -> io::Result<()> {
    use std::fs;
    fs::create_dir(dst)?;
    for item in fs::read_dir(src)? {
        let item = item?;
        let to = dst.join(item.file_name());
        let kind = item.file_type()?;
        if kind.is_dir() {
            copy_tree(&item.path(), &to)?
        } else if kind.is_file() {
            let mut input = fs::File::open(item.path())?;
            let mut output = fs::File::create_new(to)?;
            io::copy(&mut input, &mut output)?;
            output.set_permissions(input.metadata()?.permissions())?;
        } else {
            return Err(io::Error::other("unsupported seed file type"));
        }
    }
    Ok(())
}

async fn restore_marker(path: &Path, content: &str) -> Result<(), GitError> {
    use tokio::io::AsyncWriteExt;
    let mut file = fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(path)
        .await?;
    file.write_all(content.as_bytes()).await?;
    file.flush().await?;
    Ok(())
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn separates_display_path_from_branch_segments() {
        assert_eq!(
            names("🚀 Fix/bug.lock", Some("/team//review/")).unwrap(),
            (
                "rocket-Fix-bug.lock".into(),
                "team/review/rocket-Fix/bug-lock".into()
            )
        );
        assert!(names("../..", None).is_err());
    }

    #[tokio::test]
    async fn refuses_main_dirty_and_locked_worktrees() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("root");
        fs::create_dir(&root).await.unwrap();
        let runner = GitRunner::default();
        assert!(Worktrees::open(&runner, None).await.unwrap().is_none());
        assert!(
            Worktrees::open(&runner, Some(&root))
                .await
                .unwrap()
                .is_none()
        );
        for args in [
            vec!["init", "-q"],
            vec![
                "-c",
                "user.name=test",
                "-c",
                "user.email=test@example.test",
                "-c",
                "commit.gpgsign=false",
                "commit",
                "-qm",
                "initial",
                "--allow-empty",
            ],
        ] {
            runner
                .run(GitCommand::new(&root, args).write())
                .await
                .unwrap()
                .into_ok()
                .unwrap();
        }
        let catalog = Worktrees::open(&runner, Some(&root))
            .await
            .unwrap()
            .unwrap();
        assert!(catalog.remove(&root).await.is_err());
        let dst = catalog
            .create(dir.path(), "side", None, "HEAD")
            .await
            .unwrap();
        assert!(catalog.seed(&dst, "../outside", None).await.is_err());
        let file = dst.join("untracked");
        fs::write(&file, "keep").await.unwrap();
        assert!(catalog.remove(&dst).await.is_err());
        assert_eq!(fs::read_to_string(&file).await.unwrap(), "keep");
        fs::remove_file(file).await.unwrap();
        for action in ["lock", "unlock"] {
            catalog
                .write(vec!["worktree".into(), action.into(), dst.clone().into()])
                .await
                .unwrap();
            if action == "lock" {
                assert!(catalog.remove(&dst).await.is_err());
            }
        }
        catalog.remove(&dst).await.unwrap();
        catalog.prune().await.unwrap();
        assert_eq!(catalog.list().await.unwrap().len(), 1);
    }
}
