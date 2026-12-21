//! Repository, project-group, folder-workspace, and worktree catalog RPC handlers.

use std::sync::Arc;

use orca_core::models::workspace::{
    FolderWorkspaceListResult, ProjectGroupListResult, RepoListResult, RuntimeWorktreeListResult,
    RuntimeWorktreePsResult, RuntimeWorktreePsSummary, RuntimeWorktreeShowResult,
};
use serde_json::{Value, json};

use crate::error::{from_state_error, invalid_argument, runtime_error, selector_not_found};
use crate::selector::{optional_str, resolve_repo, resolve_workspace, strip_id_prefix};
use crate::{Deps, MethodRouter};

fn to_json<T: serde::Serialize>(value: T) -> Result<Value, orca_rpc::RpcError> {
    serde_json::to_value(value).map_err(|e| runtime_error(e.to_string()))
}

fn parse_limit(params: &Value, default_limit: usize) -> Result<usize, orca_rpc::RpcError> {
    match params.get("limit") {
        None | Some(Value::Null) => Ok(default_limit),
        Some(v) => v
            .as_u64()
            .map(|n| n as usize)
            .ok_or_else(|| invalid_argument("limit must be a non-negative integer")),
    }
}

pub fn register(router: &mut MethodRouter, deps: &Deps) {
    let catalog = deps.catalog.clone();
    router.insert(
        "repo.list",
        Arc::new(move |_params, _caller| {
            let catalog = catalog.clone();
            Box::pin(async move {
                let repos = catalog
                    .list_repos()
                    .iter()
                    .map(|r| r.to_summary())
                    .collect();
                to_json(RepoListResult { repos })
            })
        }),
    );

    let catalog = deps.catalog.clone();
    router.insert(
        "repo.show",
        Arc::new(move |params, _caller| {
            let catalog = catalog.clone();
            Box::pin(async move {
                let repo = resolve_repo(&catalog, &params)?;
                Ok(json!({ "repo": repo.to_summary() }))
            })
        }),
    );

    let catalog = deps.catalog.clone();
    router.insert(
        "repo.baseRefDefault",
        Arc::new(move |params, _caller| {
            let catalog = catalog.clone();
            Box::pin(async move {
                let repo = resolve_repo(&catalog, &params)?;
                let val = match repo.default_base_ref.or(repo.worktree_base_ref) {
                    Some(base) => Value::String(base),
                    None => Value::Null,
                };
                Ok(json!({ "defaultBaseRef": val }))
            })
        }),
    );

    let catalog = deps.catalog.clone();
    router.insert(
        "repo.hooks",
        Arc::new(move |params, _caller| {
            let catalog = catalog.clone();
            Box::pin(async move {
                let _repo = resolve_repo(&catalog, &params)?;
                Ok(json!({
                    "hasHooksFile": false,
                    "hooks": Value::Null,
                    "setupRunPolicy": "run-by-default",
                    "source": Value::Null,
                }))
            })
        }),
    );

    let catalog = deps.catalog.clone();
    router.insert(
        "folderWorkspace.list",
        Arc::new(move |_params, _caller| {
            let catalog = catalog.clone();
            Box::pin(async move {
                to_json(FolderWorkspaceListResult {
                    folder_workspaces: catalog.list_folder_workspaces(),
                })
            })
        }),
    );

    let catalog = deps.catalog.clone();
    router.insert(
        "projectGroup.list",
        Arc::new(move |_params, _caller| {
            let catalog = catalog.clone();
            Box::pin(async move {
                to_json(ProjectGroupListResult {
                    groups: catalog.list_project_groups(),
                })
            })
        }),
    );

    let catalog = deps.catalog.clone();
    router.insert(
        "project.list",
        Arc::new(move |_params, _caller| {
            let catalog = catalog.clone();
            Box::pin(async move {
                let repos = catalog
                    .list_repos()
                    .iter()
                    .map(|r| r.to_summary())
                    .collect();
                to_json(RepoListResult { repos })
            })
        }),
    );

    let catalog = deps.catalog.clone();
    router.insert(
        "worktree.list",
        Arc::new(move |params, _caller| {
            let catalog = catalog.clone();
            Box::pin(async move {
                let limit = parse_limit(&params, 10_000)?;
                let repo_filter = optional_str(&params, "repo").map(strip_id_prefix);
                let mut rows: Vec<_> = catalog
                    .list_workspaces()
                    .into_iter()
                    .filter(|w| repo_filter.is_none_or(|r| w.repo_id == r))
                    .map(|w| w.to_record())
                    .collect();
                let total_count = rows.len() as u64;
                let truncated = rows.len() > limit;
                rows.truncate(limit);
                to_json(RuntimeWorktreeListResult {
                    worktrees: rows,
                    total_count,
                    truncated,
                    host_scope: None,
                })
            })
        }),
    );

    let catalog = deps.catalog.clone();
    let host_installation = deps
        .host_descriptor
        .as_ref()
        .map(|d| d.installation_id.clone());
    router.insert(
        "worktree.ps",
        Arc::new(move |params, _caller| {
            let catalog = catalog.clone();
            let host_installation = host_installation.clone();
            Box::pin(async move {
                let limit = parse_limit(&params, 10_000)?;
                let mut rows: Vec<_> = catalog
                    .list_workspaces()
                    .into_iter()
                    .map(|w| RuntimeWorktreePsSummary {
                        worktree_id: orca_core::WorktreeId::from_raw(w.id),
                        display_name: w.display_name,
                        repo: w.repo_name,
                        status: w.status,
                        workspace_kind: Some(w.kind),
                        repo_id: Some(w.repo_id),
                        host_id: Some(w.host_id),
                        path: Some(w.path.to_string_lossy().into_owned()),
                        branch: w.branch,
                        is_archived: Some(w.is_archived),
                        is_main_worktree: Some(w.is_main_worktree),
                        extra: w.extra,
                    })
                    .collect();
                let total_count = rows.len() as u64;
                let truncated = rows.len() > limit;
                rows.truncate(limit);
                to_json(RuntimeWorktreePsResult {
                    worktrees: rows,
                    total_count: Some(total_count),
                    truncated: Some(truncated),
                    installation_id: host_installation,
                    host_scope: None,
                    extra: Default::default(),
                })
            })
        }),
    );

    let catalog = deps.catalog.clone();
    router.insert(
        "worktree.show",
        Arc::new(move |params, _caller| {
            let catalog = catalog.clone();
            Box::pin(async move {
                let ws = resolve_workspace(&catalog, &params)?;
                to_json(RuntimeWorktreeShowResult {
                    worktree: ws.to_record(),
                })
            })
        }),
    );

    let catalog = deps.catalog.clone();
    router.insert(
        "worktree.set",
        Arc::new(move |params, _caller| {
            let catalog = catalog.clone();
            Box::pin(async move {
                let ws = resolve_workspace(&catalog, &params)?;
                let updated = catalog.update_workspace(&ws.id, |entry| {
                    if let Some(name) = params.get("displayName").and_then(Value::as_str) {
                        let trimmed = name.trim();
                        if !trimmed.is_empty() {
                            entry.display_name = trimmed.to_owned();
                        }
                    }
                    if let Some(base) = params.get("baseRef").and_then(Value::as_str) {
                        entry.base_ref = Some(base.to_owned());
                    }
                    if let Some(linked_pr) = params.get("linkedPR") {
                        entry.linked_pr = (!linked_pr.is_null()).then(|| linked_pr.clone());
                    }
                    if let Some(archived) = params.get("isArchived").and_then(Value::as_bool) {
                        entry.is_archived = archived;
                    }
                });
                let Some(updated) = updated else {
                    return Err(selector_not_found(format!("Worktree not found: {}", ws.id)));
                };
                catalog
                    .persist_workspace_meta(&updated)
                    .await
                    .map_err(from_state_error)?;
                Ok(json!({ "ok": true }))
            })
        }),
    );

    router.insert(
        "worktree.lineageList",
        Arc::new(|_params, _caller| Box::pin(async { Ok(json!({ "lineage": [] })) })),
    );

    let catalog = deps.catalog.clone();
    router.insert(
        "worktree.listRetiredNames",
        Arc::new(move |params, _caller| {
            let catalog = catalog.clone();
            Box::pin(async move {
                let _repo = resolve_repo(&catalog, &params)?;
                Ok(json!({ "names": [] }))
            })
        }),
    );
}
