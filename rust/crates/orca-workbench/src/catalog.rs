use crate::*;
use orca_state::{ProfileStateStore, WorkspaceCatalogUpdate};
use std::path::{Path, PathBuf};

pub fn catalog_root() -> Result<PathBuf, String> {
    if let Some(path) = std::env::var_os("ORCA_WORKBENCH_DATA_DIR") {
        return Ok(path.into());
    }
    orca_state::paths::resolve_app_data_path()
        .map(|p| p.join("orca-rust"))
        .map_err(|e| e.to_string())
}

pub fn load() -> Result<OrcaStateDataSource, String> {
    runtime()?.block_on(async {
        let store = ProfileStateStore::open_profile(&catalog_root()?, "default")
            .await
            .map_err(err)?;
        let catalog = store.read_workspace_catalog().await.map_err(err)?;
        Ok(OrcaStateDataSource::from_catalog(&catalog))
    })
}
pub(crate) fn runtime() -> Result<tokio::runtime::Runtime, String> {
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .map_err(err)
}
fn err(e: impl std::fmt::Display) -> String {
    e.to_string()
}

pub fn create(
    root: &Path,
    input: &str,
    git: Option<(&str, &str)>,
) -> Result<WorkspaceRecord, String> {
    runtime()?.block_on(async {
        let path = Path::new(input);
        if !path.is_absolute() || !path.is_dir() {
            return Err("Enter an existing absolute directory".into());
        }
        let path = path.canonicalize().map_err(err)?;
        let store = ProfileStateStore::open_profile(root, "default")
            .await
            .map_err(err)?;
        let mut catalog = store.read_workspace_catalog().await.map_err(err)?;
        let mut update = WorkspaceCatalogUpdate::default();
        let mut rollback = None;
        let id = if let Some((base, name)) = git {
            use orca_git::worktrees::{Worktrees, names};
            let (_, branch) = names(name, None).map_err(err)?;
            if name != branch
                || base.is_empty()
                || base.starts_with('-')
                || base.chars().any(char::is_whitespace)
            {
                return Err("Enter a valid base branch and workspace name".into());
            }
            let runner = orca_git::GitRunner::default();
            let repo = Worktrees::open(&runner, Some(&path))
                .await
                .map_err(err)?
                .ok_or("Select a Git repository root")?;
            let parent = path.parent().ok_or("Repository needs a parent folder")?;
            let oid = repo.base(base).await.map_err(err)?;
            let dst = repo.create(parent, name, None, &oid).await.map_err(err)?;
            rollback = Some((dst.clone(), branch.clone(), oid));
            let id = orca_core::ids::WorktreeId::compose(
                path.to_str().ok_or("Invalid repository path")?,
                dst.to_str().ok_or("Invalid worktree path")?,
            )
            .as_str()
            .to_owned();
            catalog.worktree_meta.insert(
                id.clone(),
                serde_json::json!({"displayName":name,"branch":branch}),
            );
            update.worktree_meta = Some(catalog.worktree_meta.clone());
            id
        } else {
            let name = path
                .file_name()
                .and_then(|s| s.to_str())
                .ok_or("Choose a named folder")?;
            let path = path.to_str().ok_or("Invalid folder path")?;
            let id = format!("local::{path}");
            if catalog.folder_workspaces.iter().any(|f| {
                (f.folder_path == path
                    && f.execution_host_id
                        .as_ref()
                        .and_then(Option::as_ref)
                        .is_none_or(|h| h.is_local())
                    && f.connection_id.as_ref().and_then(Option::as_ref).is_none())
                    || f.id == id
            }) {
                return Err("Folder already exists".into());
            }
            catalog
                .folder_workspaces
                .push(orca_core::models::workspace::FolderWorkspace {
                    id: id.clone(),
                    name: name.into(),
                    folder_path: path.into(),
                    project_group_id: "local".into(),
                    project_id: None,
                    connection_id: None,
                    execution_host_id: None,
                    is_archived: false,
                    is_unread: false,
                    is_pinned: false,
                    extra: Default::default(),
                });
            update.folder_workspaces = Some(catalog.folder_workspaces.clone());
            id
        };
        if let Err(e) = store
            .write_workspace_catalog(catalog.revision, &update)
            .await
        {
            if let Some((dst, branch, oid)) = rollback
                && let Err(reason) = cleanup(&path, &dst, &branch, &oid).await
            {
                return Err(format!("Save failed: {e}. Cleanup incomplete: {reason}"));
            }
            return Err(format!("Could not save workspace: {e}"));
        }
        OrcaStateDataSource::from_catalog(&catalog)
            .load_snapshot()
            .workspaces
            .into_iter()
            .find(|r| r.id.as_ref() == id)
            .ok_or_else(|| "Missing workspace".into())
    })
}

async fn cleanup(root: &Path, dst: &Path, branch: &str, oid: &str) -> Result<(), String> {
    use orca_git::{GitCommand, GitRunner, worktrees::Worktrees};
    let runner = GitRunner::default();
    let reference = format!("refs/heads/{branch}");
    for (args, expected) in [
        (vec!["symbolic-ref", "HEAD"], reference.as_str()),
        (vec!["rev-parse", "HEAD"], oid),
        (
            vec![
                "status",
                "--porcelain",
                "--ignored",
                "--untracked-files=all",
                "--ignore-submodules=none",
            ],
            "",
        ),
    ] {
        let out = runner
            .run(GitCommand::new(dst, args))
            .await
            .map_err(err)?
            .into_ok()
            .map_err(err)?;
        if out.truncated || out.stdout_lossy().trim() != expected {
            return Err("Worktree changed".into());
        }
    }
    let repo = Worktrees::open(&runner, Some(root))
        .await
        .map_err(err)?
        .ok_or("Missing repository")?;
    repo.remove(dst).await.map_err(err)?;
    let listing = runner
        .run(GitCommand::new(root, ["worktree", "list", "--porcelain"]))
        .await
        .map_err(err)?
        .into_ok()
        .map_err(err)?;
    if listing.truncated
        || listing
            .stdout_lossy()
            .lines()
            .any(|line| line.strip_prefix("branch ") == Some(&reference))
    {
        return Err("Branch in use".into());
    }
    runner
        .run(GitCommand::new(root, ["update-ref", "--no-deref", "-d", &reference, oid]).write())
        .await
        .map_err(err)?
        .into_ok()
        .map_err(err)?;
    Ok(())
}

#[tokio::test]
async fn rollback_preserves_changed_worktrees_and_deletes_only_the_new_ref() {
    let temp = tempfile::tempdir().unwrap();
    let repo = temp.path().join("main");
    std::fs::create_dir(&repo).unwrap();
    let git = |args: &[&str]| {
        let result = std::process::Command::new("git")
            .current_dir(&repo)
            .args(args)
            .output()
            .unwrap();
        assert!(result.status.success(), "{:?}", result.stderr);
        String::from_utf8(result.stdout).unwrap().trim().to_owned()
    };
    git(&["init", "-q"]);
    git(&[
        "-c",
        "user.name=Fixture",
        "-c",
        "user.email=fixture@example.org",
        "commit",
        "--allow-empty",
        "-m",
        "initial",
    ]);
    let oid = git(&["rev-parse", "HEAD"]);
    let runner = orca_git::GitRunner::default();
    let worktrees = orca_git::worktrees::Worktrees::open(&runner, Some(&repo))
        .await
        .unwrap()
        .unwrap();
    let dst = worktrees
        .create(temp.path(), "topic", None, &oid)
        .await
        .unwrap();
    std::fs::write(dst.join("user.txt"), "keep").unwrap();
    assert!(cleanup(&repo, &dst, "topic", &oid).await.is_err());
    assert_eq!(std::fs::read(dst.join("user.txt")).unwrap(), b"keep");
    std::fs::remove_file(dst.join("user.txt")).unwrap();
    assert!(
        cleanup(&repo, &dst, "topic", &"0".repeat(40))
            .await
            .is_err()
    );
    assert!(dst.exists());
    cleanup(&repo, &dst, "topic", &oid).await.unwrap();
    assert!(!dst.exists());
    assert_eq!(git(&["branch", "--list", "topic"]), "");
    assert_eq!(git(&["rev-parse", "HEAD"]), oid);
}
