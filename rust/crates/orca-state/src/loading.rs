//! Single-snapshot startup profile loader and lazy GitHub cache hook (T08).
//!
//! Replaces the multi-worker startup hydration path from `src/main/persistence/loading-store/`.
//! Reads settings, UI, workspace catalog, session partitions, and SSH PTY leases in one SQLite
//! `BEGIN...COMMIT` snapshot, applies closed-tab write fences and layout normalization, and keeps
//! `orca-github-cache.db` lazy so startup restore never blocks on cache I/O.

use std::collections::BTreeMap;
use std::path::PathBuf;
use std::time::{SystemTime, UNIX_EPOCH};

use orca_core::models::settings::SettingsSnapshot;
use serde::de::DeserializeOwned;
use serde_json::Value;

use crate::error::Result;
use crate::row_cache::{GitHubCacheData, GitHubCacheStore};
use crate::store::ProfileStateStore;
use crate::topology::{
    PersistedWorkspaceSession, SshRemotePtyLease, drop_closed_terminal_tabs,
    normalize_terminal_layout,
};
use crate::types::{DomainMutation, WorkspaceCatalogSnapshot, domains};

pub const SSH_REMOTE_PTY_LEASES_DOMAIN: &str = "sshRemotePtyLeases";

const STARTUP_DOMAINS: &[&str] = &[
    domains::SETTINGS,
    domains::UI,
    domains::REPOS,
    domains::PROJECTS,
    domains::PROJECT_GROUPS,
    domains::FOLDER_WORKSPACES,
    domains::WORKTREE_META,
    domains::SSH_TARGETS,
    domains::WORKSPACE_SESSION,
    domains::WORKSPACE_SESSIONS_BY_HOST_ID,
    SSH_REMOTE_PTY_LEASES_DOMAIN,
];

/// Hydrated profile state loaded atomically at startup.
#[derive(Debug, Clone)]
pub struct LoadedProfileState {
    pub revision: i64,
    /// `None` when absent on a fresh profile; missing fields remain `None` on existing profiles
    /// to preserve migration cohorts (per T08).
    pub settings: Option<SettingsSnapshot>,
    pub ui: BTreeMap<String, Value>,
    pub catalog: WorkspaceCatalogSnapshot,
    pub workspace_session: PersistedWorkspaceSession,
    pub workspace_sessions_by_host: BTreeMap<String, PersistedWorkspaceSession>,
    pub ssh_remote_pty_leases: Vec<SshRemotePtyLease>,
    /// True if startup repair dropped closed tabs or normalized duplicate/stale layout leaves.
    pub repaired_topology: bool,
    github_cache_dir: Option<PathBuf>,
}

impl LoadedProfileState {
    /// Lazily loads `orca-github-cache.db` beside `profile-state.db` off the critical startup path.
    pub fn load_github_cache_lazy(&self) -> Result<(GitHubCacheData, bool)> {
        let Some(dir) = &self.github_cache_dir else {
            return Ok((GitHubCacheData::default(), false));
        };
        GitHubCacheStore::for_profile_dir(dir).load()
    }

    pub fn github_cache_store(&self) -> Option<GitHubCacheStore> {
        self.github_cache_dir
            .as_deref()
            .map(GitHubCacheStore::for_profile_dir)
    }

    /// Total terminal tab count across local and host partitions.
    pub fn total_terminal_tabs(&self) -> usize {
        let local: usize = self
            .workspace_session
            .tabs_by_worktree
            .values()
            .map(Vec::len)
            .sum();
        let remote: usize = self
            .workspace_sessions_by_host
            .values()
            .flat_map(|s| s.tabs_by_worktree.values())
            .map(Vec::len)
            .sum();
        local + remote
    }
}

fn current_epoch_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis()
        .min(i64::MAX as u128) as i64
}

fn decode_or_default<T: DeserializeOwned + Default>(raw: Option<&String>) -> Result<T> {
    match raw {
        Some(s) => Ok(serde_json::from_str(s)?),
        None => Ok(T::default()),
    }
}

fn repair_session(session: &mut PersistedWorkspaceSession, now_ms: i64) -> bool {
    let mut repaired = !drop_closed_terminal_tabs(session, now_ms).is_empty();
    for layout in session.terminal_layouts_by_tab_id.values_mut() {
        if normalize_terminal_layout(layout) {
            repaired = true;
        }
    }
    repaired
}

/// Loads the full profile state in one SQLite read snapshot and repairs closed-tab fences /
/// duplicate layout leaves in memory without mutating the database.
pub async fn load_profile_state(store: &ProfileStateStore) -> Result<LoadedProfileState> {
    load_profile_state_at(store, current_epoch_ms()).await
}

pub async fn load_profile_state_at(
    store: &ProfileStateStore,
    now_ms: i64,
) -> Result<LoadedProfileState> {
    let (revision, map) = store.read_domains_json(STARTUP_DOMAINS).await?;
    let settings = match map.get(domains::SETTINGS) {
        Some(raw) => Some(serde_json::from_str::<SettingsSnapshot>(raw)?),
        None => None,
    };
    let ui: BTreeMap<String, Value> = decode_or_default(map.get(domains::UI))?;
    let catalog = WorkspaceCatalogSnapshot {
        revision,
        repos: decode_or_default(map.get(domains::REPOS))?,
        projects: decode_or_default(map.get(domains::PROJECTS))?,
        project_groups: decode_or_default(map.get(domains::PROJECT_GROUPS))?,
        folder_workspaces: decode_or_default(map.get(domains::FOLDER_WORKSPACES))?,
        worktree_meta: decode_or_default(map.get(domains::WORKTREE_META))?,
        ssh_targets: decode_or_default(map.get(domains::SSH_TARGETS))?,
    };
    let mut workspace_session: PersistedWorkspaceSession =
        decode_or_default(map.get(domains::WORKSPACE_SESSION))?;
    let mut workspace_sessions_by_host: BTreeMap<String, PersistedWorkspaceSession> =
        decode_or_default(map.get(domains::WORKSPACE_SESSIONS_BY_HOST_ID))?;
    let ssh_remote_pty_leases: Vec<SshRemotePtyLease> =
        decode_or_default(map.get(SSH_REMOTE_PTY_LEASES_DOMAIN))?;

    let mut repaired_topology = repair_session(&mut workspace_session, now_ms);
    for session in workspace_sessions_by_host.values_mut() {
        if repair_session(session, now_ms) {
            repaired_topology = true;
        }
    }

    let github_cache_dir = store.path().parent().map(PathBuf::from);
    Ok(LoadedProfileState {
        revision,
        settings,
        ui,
        catalog,
        workspace_session,
        workspace_sessions_by_host,
        ssh_remote_pty_leases,
        repaired_topology,
        github_cache_dir,
    })
}

/// Applies cohort defaults strictly for keys absent from `settings` on existing profiles.
/// Never overwrites an explicit saved choice.
pub fn apply_settings_defaults(
    settings: &mut SettingsSnapshot,
    defaults: &BTreeMap<String, Value>,
) -> bool {
    let mut changed = false;
    for (k, v) in defaults {
        if !settings.extra.contains_key(k) {
            match k.as_str() {
                "defaultTuiAgent" if settings.default_tui_agent.is_some() => continue,
                "disabledTuiAgents" if settings.disabled_tui_agents.is_some() => continue,
                "hostSettingOverrides" if settings.host_setting_overrides.is_some() => continue,
                "prBotAuthorOverrides" if settings.pr_bot_author_overrides.is_some() => continue,
                "visibleTaskProviders" if settings.visible_task_providers.is_some() => continue,
                _ => {
                    settings.extra.insert(k.clone(), v.clone());
                    changed = true;
                }
            }
        }
    }
    changed
}

/// Persists repaired topology / sessions / SSH PTY leases atomically at `expected_revision`.
pub async fn persist_topology_state(
    store: &ProfileStateStore,
    expected_revision: i64,
    workspace_session: Option<&PersistedWorkspaceSession>,
    workspace_sessions_by_host: Option<&BTreeMap<String, PersistedWorkspaceSession>>,
    ssh_remote_pty_leases: Option<&[SshRemotePtyLease]>,
) -> Result<crate::store::WriteResult> {
    let mut mutations = Vec::new();
    if let Some(session) = workspace_session {
        mutations.push(DomainMutation::set_typed(
            domains::WORKSPACE_SESSION,
            session,
        )?);
    }
    if let Some(by_host) = workspace_sessions_by_host {
        mutations.push(DomainMutation::set_typed(
            domains::WORKSPACE_SESSIONS_BY_HOST_ID,
            by_host,
        )?);
    }
    if let Some(leases) = ssh_remote_pty_leases {
        mutations.push(DomainMutation::set_typed(
            SSH_REMOTE_PTY_LEASES_DOMAIN,
            &leases,
        )?);
    }
    store.write_domains(expected_revision, mutations).await
}
