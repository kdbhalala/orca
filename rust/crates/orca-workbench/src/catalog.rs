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
fn runtime() -> Result<tokio::runtime::Runtime, String> {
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
            let dst = repo.create(parent, name, None, base).await.map_err(err)?;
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
            if catalog
                .folder_workspaces
                .iter()
                .any(|f| f.folder_path == path || f.id == id)
            {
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
        store
            .write_workspace_catalog(catalog.revision, &update)
            .await
            .map_err(|e| format!("Could not save workspace. Check disk before retrying. {e}"))?;
        OrcaStateDataSource::from_catalog(&catalog)
            .load_snapshot()
            .workspaces
            .into_iter()
            .find(|r| r.id.as_ref() == id)
            .ok_or_else(|| "Missing workspace".into())
    })
}
