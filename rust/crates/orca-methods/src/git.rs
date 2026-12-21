//! Git status, branches, history, upstream, ignored, compare, and diff RPC handlers.

use std::sync::Arc;

use orca_git::parse::log::RefCategory;
use orca_git::parse::status::{Area, FileStatus};
use orca_git::{GitCommand, Tier};
use serde::Serialize;
use serde_json::{Value, json};

use crate::error::{from_git_error, invalid_argument, runtime_error};
use crate::selector::{optional_str, required_str, resolve_git_workspace};
use crate::{Deps, MethodRouter};

const DEFAULT_STATUS_ENTRY_LIMIT: usize = 5_000;
const DEFAULT_HISTORY_LIMIT: usize = 50;
const MAX_HISTORY_LIMIT: usize = 500;

// TODO(T02): move git wire types to orca-core.
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct GitStatusEntryWire {
    path: String,
    status: &'static str,
    area: &'static str,
    #[serde(skip_serializing_if = "Option::is_none")]
    old_path: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    index_oid: Option<String>,
}

// TODO(T02): move git wire types to orca-core.
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct GitUpstreamStatusWire {
    has_upstream: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    upstream_name: Option<String>,
    ahead: u32,
    behind: u32,
}

// TODO(T02): move git wire types to orca-core.
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct GitBranchRefWire {
    ref_name: String,
    name: String,
    oid: String,
    committed_at_ms: u64,
    is_remote: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    symref: Option<String>,
}

// TODO(T02): move git wire types to orca-core.
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct GitLogRefWire {
    id: String,
    name: String,
    revision: String,
    category: &'static str,
}

// TODO(T02): move git wire types to orca-core.
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct GitHistoryItemWire {
    id: String,
    parent_ids: Vec<String>,
    subject: String,
    message: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    author: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    author_email: Option<String>,
    display_id: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    timestamp_ms: Option<i64>,
    references: Vec<GitLogRefWire>,
}

fn status_str(status: FileStatus) -> &'static str {
    match status {
        FileStatus::Modified => "modified",
        FileStatus::Added => "added",
        FileStatus::Deleted => "deleted",
        FileStatus::Renamed => "renamed",
        FileStatus::Copied => "copied",
        FileStatus::Untracked => "untracked",
    }
}

fn area_str(area: Area) -> &'static str {
    match area {
        Area::Staged => "staged",
        Area::Unstaged => "unstaged",
        Area::Untracked => "untracked",
    }
}

fn status_tier(params: &Value) -> Tier {
    match optional_str(params, "admissionTier") {
        Some("interactive") => Tier::Interactive,
        Some("background") => Tier::Background,
        _ => Tier::Status,
    }
}

fn short_branch(branch: Option<&str>) -> Option<&str> {
    branch.map(|b| b.strip_prefix("refs/heads/").unwrap_or(b))
}

fn parse_numstat_z(bytes: &[u8]) -> Vec<Value> {
    let text = String::from_utf8_lossy(bytes);
    let mut entries = Vec::new();
    let mut iter = text.split('\0');
    while let Some(rec) = iter.next() {
        if rec.is_empty() {
            continue;
        }
        let mut parts = rec.splitn(3, '\t');
        let (Some(add_s), Some(del_s), Some(path_part)) =
            (parts.next(), parts.next(), parts.next())
        else {
            continue;
        };
        let path = if path_part.is_empty() {
            let _old = iter.next();
            iter.next().unwrap_or("").to_owned()
        } else {
            path_part.to_owned()
        };
        let added = add_s.parse::<u64>().unwrap_or(0);
        let removed = del_s.parse::<u64>().unwrap_or(0);
        entries.push(json!({
            "path": path,
            "status": "modified",
            "added": added,
            "removed": removed,
        }));
    }
    entries
}

pub fn register(router: &mut MethodRouter, deps: &Deps) {
    let catalog = deps.catalog.clone();
    let git = deps.git.clone();
    router.insert(
        "git.status",
        Arc::new(move |params, _caller| {
            let catalog = catalog.clone();
            let git = git.clone();
            Box::pin(async move {
                let ws = resolve_git_workspace(&catalog, &params)?;
                let tier = status_tier(&params);
                let parsed = git
                    .status(&ws.path, false, DEFAULT_STATUS_ENTRY_LIMIT, tier)
                    .await
                    .map_err(from_git_error)?;
                let status_length = parsed.status_length();
                let entries: Vec<GitStatusEntryWire> = parsed
                    .entries
                    .into_iter()
                    .map(|e| GitStatusEntryWire {
                        path: e.path,
                        status: status_str(e.status),
                        area: area_str(e.area),
                        old_path: e.old_path,
                        index_oid: e.index_oid,
                    })
                    .collect();
                let did_hit_limit = status_length > DEFAULT_STATUS_ENTRY_LIMIT;
                let conflict_operation = if parsed.unmerged_lines.is_empty() {
                    "unknown"
                } else {
                    "merge"
                };
                let (ahead, behind) = parsed.branch.upstream_ahead_behind.unwrap_or((0, 0));
                let upstream_status = GitUpstreamStatusWire {
                    has_upstream: parsed.branch.upstream_name.is_some(),
                    upstream_name: parsed.branch.upstream_name,
                    ahead,
                    behind,
                };
                let mut obj = json!({
                    "entries": entries,
                    "conflictOperation": conflict_operation,
                    "upstreamStatus": upstream_status,
                    "statusLength": status_length,
                    "didHitLimit": did_hit_limit,
                });
                if let Some(map) = obj.as_object_mut() {
                    if let Some(head) = parsed.branch.head {
                        map.insert("head".to_owned(), Value::String(head));
                    }
                    if let Some(branch) = short_branch(parsed.branch.branch.as_deref()) {
                        map.insert("branch".to_owned(), Value::String(branch.to_owned()));
                    }
                    if !parsed.ignored_paths.is_empty() {
                        map.insert(
                            "ignoredPaths".to_owned(),
                            serde_json::to_value(parsed.ignored_paths)
                                .map_err(|e| runtime_error(e.to_string()))?,
                        );
                    }
                }
                Ok(obj)
            })
        }),
    );

    let catalog = deps.catalog.clone();
    let git = deps.git.clone();
    router.insert(
        "git.upstreamStatus",
        Arc::new(move |params, _caller| {
            let catalog = catalog.clone();
            let git = git.clone();
            Box::pin(async move {
                let ws = resolve_git_workspace(&catalog, &params)?;
                let parsed = git
                    .status(&ws.path, false, 1, Tier::Status)
                    .await
                    .map_err(from_git_error)?;
                let (ahead, behind) = parsed.branch.upstream_ahead_behind.unwrap_or((0, 0));
                let res = GitUpstreamStatusWire {
                    has_upstream: parsed.branch.upstream_name.is_some(),
                    upstream_name: parsed.branch.upstream_name,
                    ahead,
                    behind,
                };
                serde_json::to_value(res).map_err(|e| runtime_error(e.to_string()))
            })
        }),
    );

    let catalog = deps.catalog.clone();
    let git = deps.git.clone();
    router.insert(
        "git.localBranches",
        Arc::new(move |params, _caller| {
            let catalog = catalog.clone();
            let git = git.clone();
            Box::pin(async move {
                let ws = resolve_git_workspace(&catalog, &params)?;
                let refs = git
                    .branch_refs(&ws.path, Tier::Status)
                    .await
                    .map_err(from_git_error)?;
                let branches: Vec<GitBranchRefWire> = refs
                    .into_iter()
                    .filter(|r| !r.is_remote())
                    .map(|r| {
                        let name = r.short_name().to_owned();
                        GitBranchRefWire {
                            ref_name: r.ref_name,
                            name,
                            oid: r.oid,
                            committed_at_ms: r.committed_at_ms,
                            is_remote: false,
                            symref: (!r.symref.is_empty()).then_some(r.symref),
                        }
                    })
                    .collect();
                Ok(json!({ "branches": branches }))
            })
        }),
    );

    let catalog = deps.catalog.clone();
    let git = deps.git.clone();
    router.insert(
        "git.refs",
        Arc::new(move |params, _caller| {
            let catalog = catalog.clone();
            let git = git.clone();
            Box::pin(async move {
                let ws = resolve_git_workspace(&catalog, &params)?;
                let query = optional_str(&params, "query").map(str::to_ascii_lowercase);
                let refs = git
                    .branch_refs(&ws.path, Tier::Status)
                    .await
                    .map_err(from_git_error)?;
                let filtered: Vec<GitBranchRefWire> = refs
                    .into_iter()
                    .filter(|r| {
                        query.as_ref().is_none_or(|q| {
                            r.short_name().to_ascii_lowercase().contains(q)
                                || r.ref_name.to_ascii_lowercase().contains(q)
                        })
                    })
                    .map(|r| {
                        let is_remote = r.is_remote();
                        let name = r.short_name().to_owned();
                        GitBranchRefWire {
                            ref_name: r.ref_name,
                            name,
                            oid: r.oid,
                            committed_at_ms: r.committed_at_ms,
                            is_remote,
                            symref: (!r.symref.is_empty()).then_some(r.symref),
                        }
                    })
                    .collect();
                Ok(json!({ "refs": filtered }))
            })
        }),
    );

    let catalog = deps.catalog.clone();
    let git = deps.git.clone();
    router.insert(
        "git.history",
        Arc::new(move |params, _caller| {
            let catalog = catalog.clone();
            let git = git.clone();
            Box::pin(async move {
                let ws = resolve_git_workspace(&catalog, &params)?;
                let limit = params
                    .get("limit")
                    .and_then(Value::as_u64)
                    .map(|n| n as usize)
                    .unwrap_or(DEFAULT_HISTORY_LIMIT)
                    .clamp(1, MAX_HISTORY_LIMIT);
                let base_ref = optional_str(&params, "baseRef").filter(|s| !s.is_empty());
                if base_ref.is_some_and(|r| r.starts_with('-')) {
                    return Err(invalid_argument("Invalid baseRef"));
                }
                let items = git
                    .log(&ws.path, limit, base_ref, Tier::Background)
                    .await
                    .map_err(from_git_error)?;
                let commits: Vec<GitHistoryItemWire> = items
                    .into_iter()
                    .map(|item| GitHistoryItemWire {
                        id: item.id,
                        parent_ids: item.parent_ids,
                        subject: item.subject,
                        message: item.message,
                        author: item.author,
                        author_email: item.author_email,
                        display_id: item.display_id,
                        timestamp_ms: item.timestamp_ms,
                        references: item
                            .references
                            .into_iter()
                            .map(|r| GitLogRefWire {
                                id: r.id,
                                name: r.name,
                                revision: r.revision,
                                category: match r.category {
                                    RefCategory::Branches => "branches",
                                    RefCategory::RemoteBranches => "remote-branches",
                                    RefCategory::Tags => "tags",
                                },
                            })
                            .collect(),
                    })
                    .collect();
                Ok(json!({ "commits": commits }))
            })
        }),
    );

    let catalog = deps.catalog.clone();
    let git = deps.git.clone();
    router.insert(
        "git.checkIgnored",
        Arc::new(move |params, _caller| {
            let catalog = catalog.clone();
            let git = git.clone();
            Box::pin(async move {
                let ws = resolve_git_workspace(&catalog, &params)?;
                let paths: Vec<String> = params
                    .get("paths")
                    .and_then(Value::as_array)
                    .ok_or_else(|| invalid_argument("paths must be an array of strings"))?
                    .iter()
                    .filter_map(Value::as_str)
                    .map(str::to_owned)
                    .collect();
                if paths.is_empty() {
                    return Ok(json!([]));
                }
                let mut stdin = Vec::new();
                for p in &paths {
                    stdin.extend_from_slice(p.as_bytes());
                    stdin.push(0);
                }
                let out = git
                    .run(
                        GitCommand::new(&ws.path, ["check-ignore", "-z", "--stdin"])
                            .tier(Tier::Status)
                            .stdin(stdin),
                    )
                    .await
                    .map_err(from_git_error)?;
                // Exit code 1 means none of the paths are ignored.
                let out = if !out.success() && out.code != Some(1) {
                    out.into_ok().map_err(from_git_error)?
                } else {
                    out
                };
                let ignored: Vec<String> = out
                    .stdout
                    .split(|&b| b == 0)
                    .filter(|s| !s.is_empty())
                    .map(|s| String::from_utf8_lossy(s).into_owned())
                    .collect();
                serde_json::to_value(ignored).map_err(|e| runtime_error(e.to_string()))
            })
        }),
    );

    let catalog = deps.catalog.clone();
    let git = deps.git.clone();
    router.insert(
        "git.branchCompare",
        Arc::new(move |params, _caller| {
            let catalog = catalog.clone();
            let git = git.clone();
            Box::pin(async move {
                let ws = resolve_git_workspace(&catalog, &params)?;
                let base_ref = required_str(&params, "baseRef", "Missing baseRef")?;
                if base_ref.starts_with('-') {
                    return Err(invalid_argument("Invalid baseRef"));
                }
                let range_three_dot = format!("{base_ref}...HEAD");
                let range_two_dot = format!("{base_ref}..HEAD");
                let diff_out = git
                    .run(
                        GitCommand::new(&ws.path, ["diff", "--numstat", "-z", &range_three_dot])
                            .tier(Tier::Interactive),
                    )
                    .await
                    .map_err(from_git_error)?
                    .into_ok()
                    .map_err(from_git_error)?;
                let entries = parse_numstat_z(&diff_out.stdout);
                let count_out = git
                    .run(
                        GitCommand::new(&ws.path, ["rev-list", "--count", &range_two_dot])
                            .tier(Tier::Interactive),
                    )
                    .await
                    .map_err(from_git_error)?
                    .into_ok()
                    .map_err(from_git_error)?;
                let commits_ahead = count_out.stdout_lossy().trim().parse::<u64>().unwrap_or(0);
                let base_oid_out = git
                    .run(
                        GitCommand::new(&ws.path, ["merge-base", base_ref, "HEAD"])
                            .tier(Tier::Interactive),
                    )
                    .await
                    .map_err(from_git_error)?;
                let base_oid = base_oid_out
                    .success()
                    .then(|| base_oid_out.stdout_lossy().trim().to_owned())
                    .filter(|s| !s.is_empty());
                let mut summary = json!({
                    "baseRef": base_ref,
                    "changedFiles": entries.len(),
                    "commitsAhead": commits_ahead,
                    "status": "ready",
                });
                if let (Some(map), Some(oid)) = (summary.as_object_mut(), base_oid) {
                    map.insert("baseOid".to_owned(), Value::String(oid));
                }
                Ok(json!({
                    "entries": entries,
                    "summary": summary,
                }))
            })
        }),
    );

    let catalog = deps.catalog.clone();
    let git = deps.git.clone();
    router.insert(
        "git.diff",
        Arc::new(move |params, _caller| {
            let catalog = catalog.clone();
            let git = git.clone();
            Box::pin(async move {
                let ws = resolve_git_workspace(&catalog, &params)?;
                let file_path = required_str(&params, "filePath", "Missing filePath")?;
                let staged = params
                    .get("staged")
                    .and_then(Value::as_bool)
                    .unwrap_or(false);
                let mut args = vec!["diff", "--no-color"];
                if staged {
                    args.push("--cached");
                }
                args.push("--");
                args.push(file_path);
                let out = git
                    .run(GitCommand::new(&ws.path, args).tier(Tier::Interactive))
                    .await
                    .map_err(from_git_error)?
                    .into_ok()
                    .map_err(from_git_error)?;
                Ok(json!({
                    "path": file_path,
                    "staged": staged,
                    "diff": out.stdout_lossy(),
                }))
            })
        }),
    );
}
