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
        let path = orca_state::profile_state_db_file(&catalog_root()?, "default");
        if !path.is_file() {
            return Ok(OrcaStateDataSource::from_catalog(&Default::default()));
        }
        let store = ProfileStateStore::open_read_only(path, "default", false)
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
    create_with(root, input, git, None)
}

/// `opened` saves a second database open when the caller already has one.
pub(crate) fn create_with(
    root: &Path,
    input: &str,
    git: Option<(&str, &str)>,
    opened: Option<ProfileStateStore>,
) -> Result<WorkspaceRecord, String> {
    runtime()?.block_on(async {
        let path = Path::new(input);
        if !path.is_absolute() || !path.is_dir() {
            return Err("Enter an existing absolute directory".into());
        }
        let path = path.canonicalize().map_err(err)?;
        let store = match opened {
            Some(store) => store,
            None => ProfileStateStore::open_profile(root, "default")
                .await
                .map_err(err)?,
        };
        let mut rollback = None;
        // The git work runs once; only the catalog change below repeats after a conflict.
        let worktree = if let Some((base, name)) = git {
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
            Some((dst, name, branch))
        } else {
            None
        };
        let mut id = String::new();
        let saved = store
            .update_workspace_catalog(|catalog| {
                let mut update = WorkspaceCatalogUpdate::default();
                if let Some((dst, name, branch)) = &worktree {
                    // An imported project keeps its own id, so its settings and approvals still apply.
                    let repo_id = crate::scripts::project::repo_id_for_path(catalog, &path);
                    id = orca_core::ids::WorktreeId::compose(
                        &repo_id.map_or_else(
                            || {
                                path.to_str()
                                    .map(str::to_owned)
                                    .ok_or("Invalid repository path")
                            },
                            Ok,
                        )?,
                        dst.to_str().ok_or("Invalid worktree path")?,
                    )
                    .as_str()
                    .to_owned();
                    catalog.worktree_meta.insert(
                        id.clone(),
                        serde_json::json!({"displayName":name,"branch":branch}),
                    );
                    update.worktree_meta = Some(catalog.worktree_meta.clone());
                } else {
                    let name = path
                        .file_name()
                        .and_then(|s| s.to_str())
                        .ok_or("Choose a named folder")?;
                    let path = path.to_str().ok_or("Invalid folder path")?;
                    id = format!("local::{path}");
                    if catalog.folder_workspaces.iter().any(|f| {
                        (f.folder_path == path
                            && f.execution_host_id
                                .as_ref()
                                .and_then(Option::as_ref)
                                .is_none_or(|h| h.is_local())
                            && f.connection_id.as_ref().and_then(Option::as_ref).is_none())
                            || f.id == id
                    }) {
                        return Err("Folder already exists".to_owned());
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
                }
                Ok(update)
            })
            .await
            .map_err(|e| format!("Could not save workspace: {e}"))
            .and_then(|changed| changed);
        let catalog = match saved {
            Ok(catalog) => catalog,
            Err(e) => {
                if let Some((dst, branch, oid)) = rollback
                    && let Err(reason) = cleanup(&path, &dst, &branch, &oid).await
                {
                    return Err(format!("{e}. Cleanup incomplete: {reason}"));
                }
                return Err(e);
            }
        };
        OrcaStateDataSource::from_catalog(&catalog)
            .load_snapshot()
            .workspaces
            .into_iter()
            .find(|r| r.id.as_ref() == id)
            .ok_or_else(|| "Missing workspace".into())
    })
}

pub enum WorktreeRemovalCheck {
    Folder,
    Remote,
    Missing,
    MainWorktree,
    Locked,
    Clean,
    Dirty { count: usize },
}

pub fn check_removal(ws: &WorkspaceRecord) -> Result<WorktreeRemovalCheck, String> {
    if ws.kind.is_folder() {
        return Ok(WorktreeRemovalCheck::Folder);
    }
    if ws.host_kind == HostKind::Ssh {
        return Ok(WorktreeRemovalCheck::Remote);
    }
    let Some(parsed) = orca_core::ids::WorktreeId::split_raw(ws.id.as_ref()) else {
        return Ok(WorktreeRemovalCheck::Folder);
    };
    let wt_path = Path::new(&parsed.worktree_path);
    if !wt_path.exists() {
        return Ok(WorktreeRemovalCheck::Missing);
    }
    let repo_root = &crate::scripts::project::repo_root(&parsed.repo_id);
    runtime()?.block_on(async {
        let runner = orca_git::GitRunner::default();
        let Some(repo) = orca_git::worktrees::Worktrees::open(&runner, Some(repo_root))
            .await
            .map_err(err)?
        else {
            return Err("Repository not found".into());
        };
        let canon_wt = wt_path
            .canonicalize()
            .unwrap_or_else(|_| wt_path.to_path_buf());
        let list = repo.list().await.map_err(err)?;
        if let Some(info) = list.iter().find(|info| {
            Path::new(&info.path)
                .canonicalize()
                .ok()
                .is_some_and(|p| p == canon_wt)
        }) {
            if info.is_main_worktree || info.is_bare {
                return Ok(WorktreeRemovalCheck::MainWorktree);
            }
            if info.locked {
                return Ok(WorktreeRemovalCheck::Locked);
            }
        }
        let status = runner
            .run(orca_git::GitCommand::new(
                wt_path,
                [
                    "--no-optional-locks",
                    "status",
                    "--porcelain",
                    "--untracked-files=all",
                ],
            ))
            .await
            .map_err(err)?
            .into_ok()
            .map_err(err)?;
        let count = status
            .stdout_lossy()
            .lines()
            .filter(|l| !l.trim().is_empty())
            .count();
        if count > 0 {
            Ok(WorktreeRemovalCheck::Dirty { count })
        } else {
            Ok(WorktreeRemovalCheck::Clean)
        }
    })
}

/// Removes a workspace from disk (only unlocked linked git worktrees) and from the catalog.
/// Folder workspace files and SSH remote files are never deleted.
pub fn remove(root: &Path, ws: &WorkspaceRecord, force: bool) -> Result<(), String> {
    runtime()?.block_on(async {
        if ws.kind == WorkspaceEntryKind::GitWorktree && ws.host_kind == HostKind::Local {
            let parsed = orca_core::ids::WorktreeId::split_raw(ws.id.as_ref())
                .ok_or("Invalid worktree ID")?;
            let repo_root = &crate::scripts::project::repo_root_in(root, &parsed.repo_id).await;
            let wt_path = Path::new(&parsed.worktree_path);
            if wt_path.exists() {
                let runner = orca_git::GitRunner::default();
                let repo = orca_git::worktrees::Worktrees::open(&runner, Some(repo_root))
                    .await
                    .map_err(err)?
                    .ok_or("Repository not found")?;
                if force {
                    remove_linked_force(&runner, repo_root, wt_path).await?;
                } else {
                    repo.remove(wt_path).await.map_err(err)?;
                }
            }
        }
        let store = ProfileStateStore::open_profile(root, "default")
            .await
            .map_err(err)?;
        store
            .update_workspace_catalog(|catalog| {
                let mut update = WorkspaceCatalogUpdate::default();
                if ws.kind.is_folder() {
                    catalog.folder_workspaces.retain(|f| f.id != ws.id.as_ref());
                    update.folder_workspaces = Some(catalog.folder_workspaces.clone());
                } else {
                    catalog.worktree_meta.remove(ws.id.as_ref());
                    update.worktree_meta = Some(catalog.worktree_meta.clone());
                }
                Ok::<_, String>(update)
            })
            .await
            .map_err(err)??;
        Ok(())
    })
}

async fn remove_linked_force(
    runner: &orca_git::GitRunner,
    repo_root: &Path,
    wt_path: &Path,
) -> Result<(), String> {
    let canon_root = repo_root.canonicalize().map_err(err)?;
    let canon_wt = wt_path.canonicalize().map_err(err)?;
    if canon_wt == canon_root {
        return Err("Cannot remove the main worktree".into());
    }
    let list = runner
        .worktree_list(&canon_root, orca_git::Tier::Interactive)
        .await
        .map_err(err)?;
    let Some(info) = list.iter().find(|info| {
        Path::new(&info.path)
            .canonicalize()
            .ok()
            .is_some_and(|p| p == canon_wt)
    }) else {
        return Err("Worktree is not registered in repository".into());
    };
    if info.is_main_worktree || info.is_bare || info.locked || info.prunable {
        return Err("Cannot remove main, bare, locked, or prunable worktree".into());
    }
    runner
        .run(
            orca_git::GitCommand::new(
                &canon_root,
                [
                    std::ffi::OsStr::new("worktree"),
                    std::ffi::OsStr::new("remove"),
                    std::ffi::OsStr::new("--force"),
                    std::ffi::OsStr::new("--"),
                    canon_wt.as_os_str(),
                ],
            )
            .tier(orca_git::Tier::Checkout)
            .write(),
        )
        .await
        .map_err(err)?
        .into_ok()
        .map_err(err)?;
    Ok(())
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

#[test]
fn remove_refuses_dirty_worktree_and_preserves_folder_files() {
    let temp = tempfile::tempdir().unwrap();
    let data = temp.path().join("data");
    std::fs::create_dir(&data).unwrap();

    // Folder workspace removal never deletes files on disk.
    let folder = temp.path().join("notes");
    std::fs::create_dir(&folder).unwrap();
    let keep = folder.join("keep.txt");
    std::fs::write(&keep, "hello").unwrap();
    let folder_ws = create(&data, folder.to_str().unwrap(), None).unwrap();
    assert!(matches!(
        check_removal(&folder_ws).unwrap(),
        WorktreeRemovalCheck::Folder
    ));
    remove(&data, &folder_ws, false).unwrap();
    assert_eq!(std::fs::read_to_string(&keep).unwrap(), "hello");

    // Dirty worktree removal is refused without force and keeps uncommitted work.
    let repo = temp.path().join("repo");
    std::fs::create_dir(&repo).unwrap();
    let git = |args: &[&str]| {
        let out = std::process::Command::new("git")
            .current_dir(&repo)
            .args(args)
            .output()
            .unwrap();
        assert!(out.status.success(), "{:?}", out.stderr);
    };
    git(&["init", "-q", "-b", "main"]);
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
    let wt_ws = create(&data, repo.to_str().unwrap(), Some(("main", "dirty-wt"))).unwrap();
    let wt_path = PathBuf::from(wt_ws.path.as_deref().unwrap());
    let uncommitted = wt_path.join("wip.txt");
    std::fs::write(&uncommitted, "unsaved").unwrap();
    assert!(matches!(
        check_removal(&wt_ws).unwrap(),
        WorktreeRemovalCheck::Dirty { count: 1 }
    ));
    assert!(remove(&data, &wt_ws, false).is_err());
    assert_eq!(std::fs::read_to_string(&uncommitted).unwrap(), "unsaved");
    remove(&data, &wt_ws, true).unwrap();
    assert!(!wt_path.exists());
}
