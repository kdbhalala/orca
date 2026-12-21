//! Typed domain models for profile index, settings, workspace catalog, and session state.

use std::collections::BTreeMap;
use std::path::Path;

use orca_core::models::settings::SettingsSnapshot;
use orca_core::models::workspace::{FolderWorkspace, ProjectGroup, RepoSummary};
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::atomic::{AtomicSnapshotWriter, AtomicSnapshotWriterOptions};
use crate::error::{Error, Result};
use crate::paths::{
    DEFAULT_LOCAL_ORCA_PROFILE_ID, DEFAULT_LOCAL_ORCA_PROFILE_NAME, is_valid_profile_id,
    profile_index_path,
};

pub const ORCA_PROFILE_INDEX_SCHEMA_VERSION: u64 = 1;

/// Exact domain names stored inside `profile_state_documents` / split tables.
pub mod domains {
    pub const SETTINGS: &str = "settings";
    pub const UI: &str = "ui";
    pub const REPOS: &str = "repos";
    pub const PROJECTS: &str = "projects";
    pub const PROJECT_HOST_SETUPS: &str = "projectHostSetups";
    pub const PROJECT_GROUPS: &str = "projectGroups";
    pub const FOLDER_WORKSPACES: &str = "folderWorkspaces";
    pub const WORKSPACE_SESSION: &str = "workspaceSession";
    pub const WORKSPACE_SESSIONS_BY_HOST_ID: &str = "workspaceSessionsByHostId";
    pub const AUTOMATION_RUNS: &str = "automationRuns";
    pub const WORKTREE_META: &str = "worktreeMeta";
    pub const WORKTREE_META_BY_IDENTITY: &str = "worktreeMetaByIdentity";
    pub const WORKTREE_IDENTITY_ALIASES: &str = "worktreeIdentityAliases";
    pub const WORKTREE_LINEAGE_BY_ID: &str = "worktreeLineageById";
    pub const WORKSPACE_LINEAGE_BY_CHILD_KEY: &str = "workspaceLineageByChildKey";
    pub const CROSS_STORE_LINEAGE_BY_CHILD_KEY: &str = "crossStoreLineageByChildKey";
    pub const HOST_REPO_CATALOG_SNAPSHOTS: &str = "hostRepoCatalogSnapshots";
    pub const REMOTE_LAYOUT_SNAPSHOTS: &str = "remoteLayoutSnapshots";
    pub const SSH_TARGETS: &str = "sshTargets";
    pub const MOBILE_TAB_SELECTIONS: &str = "mobileClientTabSelectionsByDeviceId";
}

/// One domain replacement inside an atomic profile-state transaction.
#[derive(Debug, Clone)]
pub struct DomainMutation {
    pub domain: String,
    /// `None` deletes the domain row; `Some("null")` stores explicit JSON `null`.
    pub payload: Option<String>,
    pub domain_version: Option<i64>,
    pub updated_at_ms: Option<i64>,
}

impl DomainMutation {
    pub fn set_json(domain: impl Into<String>, payload: impl Into<String>) -> Self {
        Self {
            domain: domain.into(),
            payload: Some(payload.into()),
            domain_version: None,
            updated_at_ms: None,
        }
    }

    pub fn set_typed<T: Serialize>(domain: impl Into<String>, value: &T) -> Result<Self> {
        Ok(Self::set_json(domain, serde_json::to_string(value)?))
    }

    pub fn delete(domain: impl Into<String>) -> Self {
        Self {
            domain: domain.into(),
            payload: None,
            domain_version: None,
            updated_at_ms: None,
        }
    }
}

/// Offline-readable agent hook settings subset matching `profile-state-offline-settings.ts`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AgentHookSettings {
    pub agent_status_hooks_enabled: bool,
    pub disabled_tui_agents: Vec<String>,
}

impl AgentHookSettings {
    pub fn from_settings(settings: Option<&SettingsSnapshot>) -> Self {
        let Some(settings) = settings else {
            return Self {
                agent_status_hooks_enabled: true,
                disabled_tui_agents: Vec::new(),
            };
        };
        let enabled = settings
            .extra
            .get("agentStatusHooksEnabled")
            .and_then(Value::as_bool)
            .unwrap_or(true);
        let disabled = settings.disabled_tui_agents.clone().unwrap_or_default();
        Self {
            agent_status_hooks_enabled: enabled,
            disabled_tui_agents: disabled,
        }
    }
}

// TODO(T02): move to orca-core
/// Project summary entry in the `projects` profile-state domain.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ProjectSummary {
    pub id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub display_name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub path: Option<String>,
    #[serde(flatten)]
    pub extra: BTreeMap<String, Value>,
}

// TODO(T02): move to orca-core
/// Snapshot of the workspace/project catalog domains needed by Phase 1 RPC methods.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct WorkspaceCatalogSnapshot {
    pub revision: i64,
    pub repos: Vec<RepoSummary>,
    pub projects: Vec<ProjectSummary>,
    pub project_groups: Vec<ProjectGroup>,
    pub folder_workspaces: Vec<FolderWorkspace>,
    pub worktree_meta: BTreeMap<String, Value>,
    pub ssh_targets: Vec<Value>,
}

// TODO(T02): move to orca-core
/// Selective atomic update for workspace/project catalog domains (`None` leaves domain unchanged).
#[derive(Debug, Clone, Default)]
pub struct WorkspaceCatalogUpdate {
    pub repos: Option<Vec<RepoSummary>>,
    pub projects: Option<Vec<ProjectSummary>>,
    pub project_groups: Option<Vec<ProjectGroup>>,
    pub folder_workspaces: Option<Vec<FolderWorkspace>>,
    pub worktree_meta: Option<BTreeMap<String, Value>>,
    pub ssh_targets: Option<Vec<Value>>,
}

// TODO(T02): move to orca-core
/// Flexible typed view of `workspaceSession` (or one entry of `workspaceSessionsByHostId`).
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WorkspaceSessionSnapshot {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub active_repo_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub active_worktree_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub active_tab_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tabs_by_worktree: Option<BTreeMap<String, Value>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub active_tab_id_by_worktree: Option<BTreeMap<String, Value>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub terminal_layouts_by_tab_id: Option<BTreeMap<String, Value>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub open_files_by_worktree: Option<BTreeMap<String, Value>>,
    #[serde(flatten)]
    pub extra: BTreeMap<String, Value>,
}

// TODO(T02): move to orca-core
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct OrcaProfileAvatar {
    pub kind: String,
    pub initials: String,
    pub color: String,
}

// TODO(T02): move to orca-core
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum OrcaProfileKind {
    Local,
    CloudLinked,
}

// TODO(T02): move to orca-core
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct OrcaProfileSummary {
    pub id: String,
    pub name: String,
    pub avatar: OrcaProfileAvatar,
    pub kind: OrcaProfileKind,
    pub created_at: i64,
    pub updated_at: i64,
    pub last_opened_at: i64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cloud: Option<BTreeMap<String, Value>>,
}

impl OrcaProfileSummary {
    pub fn default_local(now_ms: i64) -> Self {
        Self {
            id: DEFAULT_LOCAL_ORCA_PROFILE_ID.to_owned(),
            name: DEFAULT_LOCAL_ORCA_PROFILE_NAME.to_owned(),
            avatar: OrcaProfileAvatar {
                kind: "initials".to_owned(),
                initials: "P".to_owned(),
                color: "neutral".to_owned(),
            },
            kind: OrcaProfileKind::Local,
            created_at: now_ms,
            updated_at: now_ms,
            last_opened_at: now_ms,
            cloud: None,
        }
    }
}

// TODO(T02): move to orca-core
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct OrcaProfileIndex {
    pub schema_version: u64,
    pub active_profile_id: String,
    pub profiles: Vec<OrcaProfileSummary>,
}

/// Filters invalid entries and ensures `active_profile_id` points to a retained profile.
/// Matches `src/main/orca-profiles/profile-index-schema.ts`.
pub fn normalize_profile_index(raw: &Value) -> Option<OrcaProfileIndex> {
    let obj = raw.as_object()?;
    let arr = obj.get("profiles")?.as_array()?;
    let mut profiles = Vec::with_capacity(arr.len());
    for entry in arr {
        let Ok(summary) = serde_json::from_value::<OrcaProfileSummary>(entry.clone()) else {
            continue;
        };
        if !is_valid_profile_id(&summary.id)
            || summary.name.is_empty()
            || summary.avatar.kind != "initials"
            || summary.avatar.color != "neutral"
        {
            continue;
        }
        profiles.push(summary);
    }
    if profiles.is_empty() {
        return None;
    }
    let active_profile_id = obj
        .get("activeProfileId")
        .and_then(Value::as_str)
        .filter(|id| profiles.iter().any(|p| p.id == *id))
        .map(str::to_owned)
        .unwrap_or_else(|| profiles[0].id.clone());
    Some(OrcaProfileIndex {
        schema_version: ORCA_PROFILE_INDEX_SCHEMA_VERSION,
        active_profile_id,
        profiles,
    })
}

/// Reads and normalizes `<userData>/orca-profile-index.json`. Returns `Ok(None)` if missing.
pub fn load_profile_index(user_data_path: &Path) -> Result<Option<OrcaProfileIndex>> {
    let path = profile_index_path(user_data_path);
    let content = match std::fs::read_to_string(&path) {
        Ok(c) => c,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(err) => return Err(Error::Io(err)),
    };
    let raw: Value = serde_json::from_str(&content)?;
    normalize_profile_index(&raw)
        .map(Some)
        .ok_or_else(|| Error::ProfileIndex(format!("invalid profile index at {}", path.display())))
}

/// Persists `<userData>/orca-profile-index.json` atomically with `0o600` POSIX permissions.
pub fn save_profile_index(user_data_path: &Path, index: &OrcaProfileIndex) -> Result<()> {
    let writer = AtomicSnapshotWriter::new(
        profile_index_path(user_data_path),
        AtomicSnapshotWriterOptions {
            file_mode: Some(0o600),
            directory_mode: Some(0o700),
            skip_unchanged: false,
        },
    );
    let json = serde_json::to_string_pretty(index)?;
    writer.write_sync(|| json)
}
