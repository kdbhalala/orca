//! Phase 1 RPC method handlers implementing `orca_rpc::Dispatch` (T17 slice 1).
//! Terminal methods are intentionally excluded; `orca-orcad` wires those separately.

mod error;
mod files;
mod git;
mod host;
mod selector;
mod settings;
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
use orca_db::Db;
use orca_git::GitRunner;
use orca_rpc::{Caller, Device, Dispatch, RpcError};
use serde_json::Value;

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
    /// Optional SQLite handle for `settings.get` / `settings.update`.
    // TODO(T07): replace with profile-state document store once T07 lands.
    pub db: Option<Db>,
    pub settings_fallback: Arc<RwLock<SettingsSnapshot>>,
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
            db: None,
            settings_fallback: Arc::new(RwLock::new(SettingsSnapshot::default())),
            ssh_targets: Vec::new(),
            ripgrep_path: None,
        }
    }

    pub fn with_db(mut self, db: Db) -> Self {
        self.db = Some(db);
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
}

/// Thread-safe in-memory catalog backing workspace/repo listing and selector resolution.
// TODO(T07): back with profile-state store once T07 lands.
#[derive(Clone, Default)]
pub struct WorkspaceCatalog {
    inner: Arc<RwLock<CatalogInner>>,
}

impl WorkspaceCatalog {
    pub fn new() -> Self {
        Self::default()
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
    settings::register(router, &deps);
    workspace::register(router, &deps);
    git::register(router, &deps);
    files::register(router, &deps);
}
