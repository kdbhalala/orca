//! A project's script settings and the stored approvals.

use std::path::{Path, PathBuf};

use orca_core::models::workspace::RepoSummary;
use orca_setup::policy::{Approval, Settings};
use orca_setup::trust::{self, Kind};
use orca_state::{
    DomainMutation, ProfileStateStore, WorkspaceCatalogSnapshot, WorkspaceCatalogUpdate,
};
use serde_json::{Value, json};

use crate::catalog::runtime;

#[derive(Clone, Debug)]
pub struct Project {
    /// The repo id; the trust store's key.
    pub id: String,
    pub root: PathBuf,
    pub name: String,
    pub settings: Settings,
    /// Repo-wide trust is ignored for an id that lives on several hosts.
    pub several_hosts: bool,
    pub folder: bool,
    pub remote: bool,
}

fn err(e: impl std::fmt::Display) -> String {
    e.to_string()
}

fn repo_path(repo: &RepoSummary) -> Option<&str> {
    repo.extra.get("path").and_then(Value::as_str)
}

fn is_remote(repo: &RepoSummary) -> bool {
    repo.connection_id.as_ref().is_some_and(Option::is_some)
        || repo
            .extra
            .get("executionHostId")
            .and_then(Value::as_str)
            .is_some_and(|h| h != "local")
}

fn same_path(a: &Path, b: &Path) -> bool {
    a == b || matches!((a.canonicalize(), b.canonicalize()), (Ok(a), Ok(b)) if a == b)
}

/// The id of a stored local project at `path`.
pub(crate) fn repo_id_for_path(catalog: &WorkspaceCatalogSnapshot, path: &Path) -> Option<String> {
    catalog
        .repos
        .iter()
        .find(|r| !is_remote(r) && repo_path(r).is_some_and(|p| same_path(Path::new(p), path)))
        .map(|r| r.id.clone())
}

fn file_name(path: &Path) -> String {
    path.file_name().map_or_else(
        || path.display().to_string(),
        |n| n.to_string_lossy().into_owned(),
    )
}

/// The project behind a repo id. A project this app created has its path as its id.
pub(crate) fn from_catalog(catalog: &WorkspaceCatalogSnapshot, id: &str) -> Project {
    let matches: Vec<&RepoSummary> = catalog.repos.iter().filter(|r| r.id == id).collect();
    let repo = matches.iter().find(|r| !is_remote(r)).or(matches.first());
    let root = PathBuf::from(repo.and_then(|r| repo_path(r)).unwrap_or(id));
    Project {
        id: id.to_owned(),
        name: repo
            .and_then(|r| r.display_name.clone())
            .unwrap_or_else(|| file_name(&root)),
        settings: Settings::from_json(repo.and_then(|r| r.extra.get("hookSettings"))),
        several_hosts: matches.len() > 1,
        folder: repo.is_some_and(|r| r.extra.get("kind").and_then(Value::as_str) == Some("folder")),
        remote: repo.is_some_and(|r| is_remote(r)),
        root,
    }
}

pub(crate) async fn open(root: &Path) -> Result<ProfileStateStore, String> {
    ProfileStateStore::open_profile(root, "default")
        .await
        .map_err(err)
}

/// The project whose repository is at `path`.
pub(crate) async fn at_path(store: &ProfileStateStore, path: &Path) -> Result<Project, String> {
    let catalog = store.read_workspace_catalog().await.map_err(err)?;
    let id = repo_id_for_path(&catalog, path).unwrap_or_else(|| path.display().to_string());
    Ok(from_catalog(&catalog, &id))
}

pub(crate) async fn repo_root_in(data: &Path, id: &str) -> PathBuf {
    let catalog = match open(data).await {
        Ok(store) => store.read_workspace_catalog().await.ok(),
        Err(_) => None,
    };
    catalog.map_or_else(|| PathBuf::from(id), |c| from_catalog(&c, id).root)
}

pub(crate) fn repo_root(id: &str) -> PathBuf {
    let found = crate::catalog::catalog_root().and_then(|data| {
        if !orca_state::profile_state_db_file(&data, "default").is_file() {
            return Ok(PathBuf::from(id));
        }
        Ok(runtime()?.block_on(repo_root_in(&data, id)))
    });
    found.unwrap_or_else(|_| PathBuf::from(id))
}

async fn read_ui(store: &ProfileStateStore) -> Result<(i64, Value), String> {
    let (revision, map) = store
        .read_domains_json(&[orca_state::types::domains::UI])
        .await
        .map_err(err)?;
    let ui = match map.get(orca_state::types::domains::UI) {
        Some(raw) => serde_json::from_str(raw).map_err(|e| format!("Stored UI state: {e}"))?,
        None => json!({}),
    };
    Ok((revision, ui))
}

/// `ui.trustedOrcaHooks`. Unreadable state approves nothing.
pub(crate) async fn read_trust(data: &Path) -> Value {
    match open(data).await {
        Ok(store) => trust_in(&store).await,
        Err(_) => Value::Null,
    }
}

pub(crate) async fn trust_in(store: &ProfileStateStore) -> Value {
    read_ui(store)
        .await
        .map_or(Value::Null, |(_, ui)| ui["trustedOrcaHooks"].clone())
}

async fn update_trust(data: &Path, change: impl Fn(&mut Value)) -> Result<(), String> {
    let store = open(data).await?;
    let mut last = String::new();
    for _ in 0..3 {
        let (revision, mut ui) = read_ui(&store).await?;
        let Some(object) = ui.as_object_mut() else {
            return Err("Stored UI state is not an object".into());
        };
        change(
            object
                .entry("trustedOrcaHooks")
                .or_insert_with(|| json!({})),
        );
        let mutation =
            DomainMutation::set_typed(orca_state::types::domains::UI, &ui).map_err(err)?;
        match store.write_domains(revision, vec![mutation]).await {
            Ok(_) => return Ok(()),
            Err(e) => last = e.to_string(),
        }
    }
    Err(last)
}

fn now_ms() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| i64::try_from(d.as_millis()).unwrap_or(0))
}

/// Saves the answer "run this text" or "always trust" and returns what is approved now.
pub(crate) async fn approve(
    data: &Path,
    project: &Project,
    kind: Kind,
    content: &str,
    always: bool,
) -> Result<Approval, String> {
    let hash = trust::hash(content);
    update_trust(data, |store| {
        if always {
            trust::trust_always(store, &project.id, now_ms());
        } else if !content.is_empty() {
            trust::confirm(store, &project.id, kind, &hash, now_ms());
        }
    })
    .await?;
    let stored = Approval::stored(
        &read_trust(data).await,
        &project.id,
        kind,
        project.several_hosts,
    );
    Ok(stored)
}

/// One local git project for the settings page.
#[derive(Clone, Debug)]
pub struct Listed {
    pub project: Project,
    pub approved: bool,
}

/// Every local git project that has a settings entry or a worktree.
pub fn list(data: &Path) -> Result<Vec<Listed>, String> {
    if !orca_state::profile_state_db_file(data, "default").is_file() {
        return Ok(Vec::new());
    }
    runtime()?.block_on(async {
        let catalog = open(data)
            .await?
            .read_workspace_catalog()
            .await
            .map_err(err)?;
        let trust = read_trust(data).await;
        let mut ids: Vec<String> = catalog.repos.iter().map(|r| r.id.clone()).collect();
        ids.extend(catalog.worktree_meta.keys().filter_map(|id| {
            orca_core::ids::WorktreeId::split_raw(id).map(|parsed| parsed.repo_id.to_string())
        }));
        ids.sort();
        ids.dedup();
        Ok(ids
            .iter()
            .map(|id| from_catalog(&catalog, id))
            .filter(|p| !p.remote && !p.folder)
            .map(|project| Listed {
                approved: trust::has_approval(&trust, &project.id),
                project,
            })
            .collect())
    })
}

/// Saves a project's `hookSettings`, keeping the fields this app does not show.
pub fn save(data: &Path, project: &Project, settings: &Settings) -> Result<(), String> {
    runtime()?.block_on(async {
        let store = open(data).await?;
        store
            .update_workspace_catalog(|catalog| {
                if !catalog.repos.iter().any(|r| r.id == project.id) {
                    let entry = json!({
                        "id": project.id,
                        "displayName": project.name,
                        "path": project.root,
                    });
                    catalog
                        .repos
                        .push(serde_json::from_value(entry).map_err(err)?);
                }
                for repo in catalog.repos.iter_mut().filter(|r| r.id == project.id) {
                    let hooks = repo
                        .extra
                        .entry("hookSettings".into())
                        .or_insert_with(|| json!({"mode": "auto"}));
                    if !hooks.is_object() {
                        *hooks = json!({"mode": "auto"});
                    }
                    if let Some(source) = &settings.source {
                        hooks["commandSourcePolicy"] = json!(source);
                    }
                    if let Some(run) = &settings.run {
                        hooks["setupRunPolicy"] = json!(run);
                    }
                    hooks["scripts"] =
                        json!({"setup": settings.setup, "archive": settings.archive});
                }
                Ok::<_, String>(WorkspaceCatalogUpdate {
                    repos: Some(catalog.repos.clone()),
                    ..Default::default()
                })
            })
            .await
            .map_err(err)?
            .map(|_| ())
    })
}

pub fn forget_approval(data: &Path, project: &Project) -> Result<(), String> {
    runtime()?.block_on(update_trust(data, |store| trust::clear(store, &project.id)))
}
