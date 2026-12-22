//! Phase 1 RPC method handlers implementing `orca_rpc::Dispatch` (T17 slice 1).
//! Terminal methods are intentionally excluded; `orca-orcad` wires those separately.

mod error;
mod files;
mod git;
mod health;
mod host;
mod quick_commands;
mod selector;
mod settings;
pub use settings::Profile;
mod workspace;

use std::collections::{BTreeMap, HashMap};
use std::future::Future;
use std::path::{Path, PathBuf};
use std::pin::Pin;
use std::sync::{Arc, RwLock};

use orca_core::HostId;
use orca_core::models::host::{RuntimeHostDescriptor, SshTargetSummary};
use orca_core::models::settings::SettingsSnapshot;
use orca_core::models::workspace::{
    FolderWorkspace, ProjectGroup, RepoSummary, RuntimeWorkspaceKind, RuntimeWorktreeRecord,
    RuntimeWorktreeStatus,
};
use orca_git::GitRunner;
use orca_rpc::{Caller, Device, Dispatch, RpcError};
use orca_state::{DomainMutation, ProfileStateStore, types::domains};
use serde_json::{Map, Value};

pub type BoxFuture<'a, T> = Pin<Box<dyn Future<Output = T> + Send + 'a>>;
pub type HandlerFn =
    Arc<dyn Fn(Value, Caller) -> BoxFuture<'static, Result<Value, RpcError>> + Send + Sync>;

/// Static dispatch table mapping RPC method names to async handlers.
/// Implements `orca_rpc::Dispatch` so `orca-orcad` can mount it directly or compose it with
/// terminal handlers via `MethodRouter::contains` and `MethodRouter::dispatch`.
#[derive(Clone, Default)]
pub struct MethodRouter {
    handlers: HashMap<&'static str, HandlerFn>,
}

impl MethodRouter {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn insert(&mut self, method: &'static str, handler: HandlerFn) {
        self.handlers.insert(method, handler);
    }

    pub fn contains(&self, method: &str) -> bool {
        self.handlers.contains_key(method)
    }

    pub fn methods(&self) -> Vec<&'static str> {
        let mut names: Vec<_> = self.handlers.keys().copied().collect();
        names.sort_unstable();
        names
    }

    pub async fn dispatch(
        &self,
        method: &str,
        params: Value,
        caller: Caller,
    ) -> Result<Value, RpcError> {
        let Some(handler) = self.handlers.get(method) else {
            return Err(RpcError::new(
                "method_not_found",
                format!("Unknown method: {method}"),
            ));
        };
        handler(params, caller).await
    }
}

impl Dispatch for MethodRouter {
    fn call(
        &self,
        method: &str,
        params: Value,
        caller: Caller,
    ) -> impl Future<Output = Result<Value, RpcError>> + Send {
        let handler = self.handlers.get(method).cloned();
        let method = method.to_owned();
        async move {
            match handler {
                Some(h) => h(params, caller).await,
                None => Err(RpcError::new(
                    "method_not_found",
                    format!("Unknown method: {method}"),
                )),
            }
        }
    }

    fn allow_share(&self, _device: &Device, _rule: &str, _method: &str, _params: &Value) -> bool {
        false
    }
}

/// Capabilities advertised by Phase 1 `status.get`. Add only capabilities actually implemented.
pub const DEFAULT_CAPABILITIES: &[&str] = &[];

/// Shared dependencies injected into all Phase 1 method handlers.
#[derive(Clone)]
pub struct Deps {
    pub runtime_id: String,
    pub app_version: String,
    pub host_descriptor: Option<RuntimeHostDescriptor>,
    pub capabilities: Vec<String>,
    pub catalog: WorkspaceCatalog,
    pub git: Arc<GitRunner>,
    /// Profile-state SQLite authority backing workspace catalog writes.
    pub state: Option<ProfileStateStore>,
    /// The same authority as `settings.*` and `ui.*` see it.
    pub profile: Profile,
    pub settings_fallback: Arc<RwLock<SettingsSnapshot>>,
    pub ui_fallback: Arc<RwLock<Map<String, Value>>>,
    pub ssh_targets: Vec<SshTargetSummary>,
    pub ripgrep_path: Option<PathBuf>,
}

impl Deps {
    pub fn new(runtime_id: impl Into<String>, catalog: WorkspaceCatalog) -> Self {
        Self {
            runtime_id: runtime_id.into(),
            app_version: env!("CARGO_PKG_VERSION").to_owned(),
            host_descriptor: None,
            capabilities: DEFAULT_CAPABILITIES
                .iter()
                .map(|s| (*s).to_owned())
                .collect(),
            catalog,
            git: Arc::new(GitRunner::default()),
            state: None,
            profile: Profile::default(),
            settings_fallback: Arc::new(RwLock::new(SettingsSnapshot::default())),
            ui_fallback: Arc::new(RwLock::new(Map::new())),
            ssh_targets: Vec::new(),
            ripgrep_path: None,
        }
    }

    pub fn with_state(mut self, state: ProfileStateStore) -> Self {
        self.catalog.attach_state(state.clone());
        self.profile = state.clone().into();
        self.state = Some(state);
        self
    }

    pub fn with_git(mut self, git: Arc<GitRunner>) -> Self {
        self.git = git;
        self
    }

    pub fn with_host_descriptor(mut self, descriptor: RuntimeHostDescriptor) -> Self {
        self.host_descriptor = Some(descriptor);
        self
    }

    pub fn with_ssh_targets(mut self, targets: Vec<SshTargetSummary>) -> Self {
        self.ssh_targets = targets;
        self
    }

    pub fn with_ripgrep_path(mut self, path: impl Into<PathBuf>) -> Self {
        self.ripgrep_path = Some(path.into());
        self
    }
}

/// Repository record held by `WorkspaceCatalog`.
// TODO(T02): reconcile with full catalog row once T07 lands.
#[derive(Debug, Clone)]
pub struct RepoEntry {
    pub id: String,
    pub display_name: Option<String>,
    pub path: PathBuf,
    pub connection_id: Option<String>,
    pub worktree_base_ref: Option<String>,
    pub default_base_ref: Option<String>,
    pub extra: BTreeMap<String, Value>,
}

impl RepoEntry {
    pub fn to_summary(&self) -> RepoSummary {
        RepoSummary {
            id: self.id.clone(),
            display_name: self.display_name.clone(),
            connection_id: Some(self.connection_id.clone()),
            worktree_base_ref: self.worktree_base_ref.clone().map(Some),
            extra: self.extra.clone(),
        }
    }
}

/// Worktree or folder-workspace record held by `WorkspaceCatalog`.
// TODO(T02): reconcile with full workspace row once T07 lands.
#[derive(Debug, Clone)]
pub struct WorkspaceEntry {
    pub id: String,
    pub repo_id: String,
    pub repo_name: String,
    pub display_name: String,
    pub path: PathBuf,
    pub kind: RuntimeWorkspaceKind,
    pub host_id: HostId,
    pub branch: Option<String>,
    pub base_ref: Option<String>,
    pub linked_pr: Option<Value>,
    pub status: RuntimeWorktreeStatus,
    pub is_archived: bool,
    pub is_main_worktree: bool,
    pub extra: BTreeMap<String, Value>,
}

impl WorkspaceEntry {
    pub fn git(
        id: impl Into<String>,
        repo_id: impl Into<String>,
        repo_name: impl Into<String>,
        display_name: impl Into<String>,
        path: impl Into<PathBuf>,
    ) -> Self {
        Self {
            id: id.into(),
            repo_id: repo_id.into(),
            repo_name: repo_name.into(),
            display_name: display_name.into(),
            path: path.into(),
            kind: RuntimeWorkspaceKind::Git,
            host_id: HostId::local(),
            branch: None,
            base_ref: None,
            linked_pr: None,
            status: RuntimeWorktreeStatus::Idle,
            is_archived: false,
            is_main_worktree: true,
            extra: BTreeMap::new(),
        }
    }

    pub fn folder(
        id: impl Into<String>,
        repo_id: impl Into<String>,
        display_name: impl Into<String>,
        path: impl Into<PathBuf>,
    ) -> Self {
        let name = display_name.into();
        Self {
            id: id.into(),
            repo_id: repo_id.into(),
            repo_name: name.clone(),
            display_name: name,
            path: path.into(),
            kind: RuntimeWorkspaceKind::FolderWorkspace,
            host_id: HostId::local(),
            branch: None,
            base_ref: None,
            linked_pr: None,
            status: RuntimeWorktreeStatus::Idle,
            is_archived: false,
            is_main_worktree: false,
            extra: BTreeMap::new(),
        }
    }

    pub fn to_record(&self) -> RuntimeWorktreeRecord {
        let mut extra = self.extra.clone();
        extra.insert(
            "path".to_owned(),
            Value::String(self.path.to_string_lossy().into_owned()),
        );
        extra.insert("repoId".to_owned(), Value::String(self.repo_id.clone()));
        if let Some(branch) = &self.branch {
            extra.insert("branch".to_owned(), Value::String(branch.clone()));
        }
        RuntimeWorktreeRecord {
            id: Some(self.id.clone()),
            worktree_id: Some(orca_core::WorktreeId::from_raw(self.id.clone())),
            display_name: Some(self.display_name.clone()),
            host_id: Some(self.host_id.clone()),
            base_ref: self.base_ref.clone(),
            linked_pr: self.linked_pr.clone().map(Some),
            extra,
        }
    }
}

#[derive(Default)]
struct CatalogInner {
    repos: Vec<RepoEntry>,
    workspaces: Vec<WorkspaceEntry>,
    folder_workspaces: Vec<FolderWorkspace>,
    project_groups: Vec<ProjectGroup>,
    state: Option<ProfileStateStore>,
}

/// Thread-safe workspace/repo catalog backed by `orca-state::ProfileStateStore` when attached.
#[derive(Clone, Default)]
pub struct WorkspaceCatalog {
    inner: Arc<RwLock<CatalogInner>>,
}

impl WorkspaceCatalog {
    pub fn new() -> Self {
        Self::default()
    }

    /// Loads repos, project groups, folder workspaces, and worktree metadata from `orca-state`.
    pub async fn from_state(state: ProfileStateStore) -> Result<Self, orca_state::Error> {
        let catalog = Self::new();
        catalog.attach_state(state.clone());
        catalog.reload_from_state(&state).await?;
        Ok(catalog)
    }

    pub fn attach_state(&self, state: ProfileStateStore) {
        if let Ok(mut inner) = self.inner.write() {
            inner.state = Some(state);
        }
    }

    pub fn state(&self) -> Option<ProfileStateStore> {
        self.inner.read().ok()?.state.clone()
    }

    pub async fn reload_from_state(
        &self,
        state: &ProfileStateStore,
    ) -> Result<(), orca_state::Error> {
        let snap = state.read_workspace_catalog().await?;
        let repos = snap
            .repos
            .into_iter()
            .map(|r| {
                let path = r
                    .extra
                    .get("path")
                    .and_then(Value::as_str)
                    .map(PathBuf::from)
                    .unwrap_or_default();
                let default_base_ref = r
                    .extra
                    .get("defaultBaseRef")
                    .and_then(Value::as_str)
                    .map(str::to_owned);
                RepoEntry {
                    id: r.id,
                    display_name: r.display_name,
                    path,
                    connection_id: r.connection_id.flatten(),
                    worktree_base_ref: r.worktree_base_ref.flatten(),
                    default_base_ref,
                    extra: r.extra,
                }
            })
            .collect();
        let mut inner = self
            .inner
            .write()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        inner.repos = repos;
        inner.folder_workspaces = snap.folder_workspaces;
        inner.project_groups = snap.project_groups;
        // Overlay persisted worktree metadata onto existing workspace entries.
        for (id, meta) in snap.worktree_meta {
            if let Some(obj) = meta.as_object()
                && let Some(ws) = inner.workspaces.iter_mut().find(|w| w.id == id)
            {
                if let Some(name) = obj.get("displayName").and_then(Value::as_str) {
                    ws.display_name = name.to_owned();
                }
                if let Some(base) = obj.get("baseRef").and_then(Value::as_str) {
                    ws.base_ref = Some(base.to_owned());
                }
                if let Some(lp) = obj.get("linkedPR") {
                    ws.linked_pr = (!lp.is_null()).then(|| lp.clone());
                }
                if let Some(arch) = obj.get("isArchived").and_then(Value::as_bool) {
                    ws.is_archived = arch;
                }
            }
        }
        Ok(())
    }

    /// Persists one workspace's metadata patch into `orca-state`'s `worktreeMeta` domain.
    pub async fn persist_workspace_meta(
        &self,
        ws: &WorkspaceEntry,
    ) -> Result<(), orca_state::Error> {
        let Some(state) = self.state() else {
            return Ok(());
        };
        let mut entry_meta = Map::new();
        entry_meta.insert(
            "displayName".to_owned(),
            Value::String(ws.display_name.clone()),
        );
        if let Some(base) = &ws.base_ref {
            entry_meta.insert("baseRef".to_owned(), Value::String(base.clone()));
        }
        if let Some(lp) = &ws.linked_pr {
            entry_meta.insert("linkedPR".to_owned(), lp.clone());
        } else {
            entry_meta.insert("linkedPR".to_owned(), Value::Null);
        }
        entry_meta.insert("isArchived".to_owned(), Value::Bool(ws.is_archived));
        let entry_val = Value::Object(entry_meta);

        for attempt in 0..2 {
            let (rev, map) = state.read_domains_json(&[domains::WORKTREE_META]).await?;
            let mut root: Map<String, Value> = match map.get(domains::WORKTREE_META) {
                Some(raw) => serde_json::from_str(raw)?,
                None => Map::new(),
            };
            root.insert(ws.id.clone(), entry_val.clone());
            let mutation = DomainMutation::set_typed(domains::WORKTREE_META, &root)?;
            match state.write_domains(rev, vec![mutation]).await {
                Ok(_) => return Ok(()),
                Err(orca_state::Error::RevisionConflict { .. }) if attempt == 0 => continue,
                Err(err) => return Err(err),
            }
        }
        Ok(())
    }

    pub fn add_repo(&self, repo: RepoEntry) {
        if let Ok(mut inner) = self.inner.write() {
            inner.repos.retain(|r| r.id != repo.id);
            inner.repos.push(repo);
        }
    }

    pub fn add_workspace(&self, ws: WorkspaceEntry) {
        if let Ok(mut inner) = self.inner.write() {
            inner.workspaces.retain(|w| w.id != ws.id);
            inner.workspaces.push(ws);
        }
    }

    pub fn add_folder_workspace(&self, folder: FolderWorkspace) {
        if let Ok(mut inner) = self.inner.write() {
            inner.folder_workspaces.retain(|f| f.id != folder.id);
            inner.folder_workspaces.push(folder);
        }
    }

    pub fn add_project_group(&self, group: ProjectGroup) {
        if let Ok(mut inner) = self.inner.write() {
            inner.project_groups.retain(|g| g.id != group.id);
            inner.project_groups.push(group);
        }
    }

    pub fn list_repos(&self) -> Vec<RepoEntry> {
        self.inner
            .read()
            .map(|g| g.repos.clone())
            .unwrap_or_default()
    }

    pub fn list_workspaces(&self) -> Vec<WorkspaceEntry> {
        self.inner
            .read()
            .map(|g| g.workspaces.clone())
            .unwrap_or_default()
    }

    pub fn list_folder_workspaces(&self) -> Vec<FolderWorkspace> {
        self.inner
            .read()
            .map(|g| g.folder_workspaces.clone())
            .unwrap_or_default()
    }

    pub fn list_project_groups(&self) -> Vec<ProjectGroup> {
        self.inner
            .read()
            .map(|g| g.project_groups.clone())
            .unwrap_or_default()
    }

    pub fn find_repo(&self, id: &str) -> Option<RepoEntry> {
        self.inner
            .read()
            .ok()?
            .repos
            .iter()
            .find(|r| r.id == id)
            .cloned()
    }

    pub fn find_workspace(&self, id: &str) -> Option<WorkspaceEntry> {
        self.inner
            .read()
            .ok()?
            .workspaces
            .iter()
            .find(|w| w.id == id)
            .cloned()
    }

    pub fn find_workspace_by_path(&self, path: &Path) -> Option<WorkspaceEntry> {
        self.inner
            .read()
            .ok()?
            .workspaces
            .iter()
            .find(|w| w.path == path)
            .cloned()
    }

    pub fn update_workspace<F>(&self, id: &str, f: F) -> Option<WorkspaceEntry>
    where
        F: FnOnce(&mut WorkspaceEntry),
    {
        let mut inner = self.inner.write().ok()?;
        let ws = inner.workspaces.iter_mut().find(|w| w.id == id)?;
        f(ws);
        Some(ws.clone())
    }
}

/// Mounts all Phase 1 (non-terminal) RPC method handlers into `router`.
pub fn register(router: &mut MethodRouter, deps: Deps) {
    host::register(router, &deps);
    health::register(router, &deps);
    settings::register(router, &deps);
    workspace::register(router, &deps);
    git::register(router, &deps);
    files::register(router, &deps);
}
