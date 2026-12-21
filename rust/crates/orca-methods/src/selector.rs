//! Worktree and repository selector resolution for Phase 1 RPC methods.

use std::path::Path;

use orca_core::models::workspace::RuntimeWorkspaceKind;
use orca_rpc::RpcError;
use serde_json::Value;

use crate::error::{invalid_argument, selector_not_found};
use crate::{RepoEntry, WorkspaceCatalog, WorkspaceEntry};

pub fn strip_id_prefix(selector: &str) -> &str {
    selector.strip_prefix("id:").unwrap_or(selector)
}

pub fn required_str<'a>(params: &'a Value, key: &str, message: &str) -> Result<&'a str, RpcError> {
    params
        .get(key)
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| invalid_argument(message))
}

pub fn optional_str<'a>(params: &'a Value, key: &str) -> Option<&'a str> {
    params.get(key).and_then(Value::as_str)
}

pub fn resolve_workspace(
    catalog: &WorkspaceCatalog,
    params: &Value,
) -> Result<WorkspaceEntry, RpcError> {
    let raw = required_str(params, "worktree", "Missing worktree selector")?;
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err(invalid_argument("Missing worktree selector"));
    }
    let key = strip_id_prefix(trimmed);
    let match_folders = params
        .get("matchFolderWorkspaces")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    catalog
        .find_workspace(key)
        .or_else(|| {
            (!match_folders)
                .then(|| catalog.find_workspace_by_path(Path::new(key)))
                .flatten()
        })
        .ok_or_else(|| selector_not_found(format!("Worktree not found: {trimmed}")))
}

pub fn resolve_git_workspace(
    catalog: &WorkspaceCatalog,
    params: &Value,
) -> Result<WorkspaceEntry, RpcError> {
    let ws = resolve_workspace(catalog, params)?;
    if ws.kind == RuntimeWorkspaceKind::FolderWorkspace {
        return Err(invalid_argument(format!(
            "Workspace '{}' is a folder workspace, not a git worktree",
            ws.id
        )));
    }
    Ok(ws)
}

pub fn resolve_repo(catalog: &WorkspaceCatalog, params: &Value) -> Result<RepoEntry, RpcError> {
    let raw = required_str(params, "repo", "Missing repo selector")?;
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err(invalid_argument("Missing repo selector"));
    }
    let key = strip_id_prefix(trimmed);
    catalog
        .find_repo(key)
        .ok_or_else(|| selector_not_found(format!("Repository not found: {trimmed}")))
}
