//! Workspace tree data models and the `WorkspaceDataSource` trait backed by
//! either `orca-state` (real catalog snapshots) or synthetic fixtures.

use std::collections::{BTreeMap, HashMap};

use gpui::SharedString;
use orca_core::ids::WorktreeId;
use orca_state::{LoadedProfileState, WorkspaceCatalogSnapshot};
use serde_json::Value;

/// Execution host class displayed in the sidebar tree and status bar.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum HostKind {
    Local,
    Wsl,
    Ssh,
}

impl HostKind {
    #[must_use]
    pub const fn badge_label(self) -> Option<&'static str> {
        match self {
            Self::Local => None,
            Self::Wsl => Some("WSL"),
            Self::Ssh => Some("SSH"),
        }
    }

    #[must_use]
    pub const fn display_label(self) -> &'static str {
        match self {
            Self::Local => "Local",
            Self::Wsl => "WSL",
            Self::Ssh => "SSH",
        }
    }
}

/// Workspace backing kind. Folder workspaces never assume git metadata.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum WorkspaceEntryKind {
    GitWorktree,
    Folder,
    RemoteWorkspace,
    EphemeralVm,
}

impl WorkspaceEntryKind {
    #[must_use]
    pub const fn is_folder(self) -> bool {
        matches!(self, Self::Folder)
    }

    #[must_use]
    pub const fn badge_label(self) -> &'static str {
        match self {
            Self::GitWorktree => "git",
            Self::Folder => "folder",
            Self::RemoteWorkspace => "remote",
            Self::EphemeralVm => "vm",
        }
    }
}

/// Live agent status rendered per workspace row.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum AgentStatus {
    #[default]
    Idle,
    Working {
        spinner_frame: u8,
    },
    NeedsAttention,
    Failed,
}

impl AgentStatus {
    #[must_use]
    pub const fn is_working(self) -> bool {
        matches!(self, Self::Working { .. })
    }

    pub fn advance_spinner(&mut self) {
        if let Self::Working { spinner_frame } = self {
            *spinner_frame = spinner_frame.wrapping_add(1) % 8;
        }
    }
}

/// Lightweight git diff count summary (only present on git-backed workspaces).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct GitSummary {
    pub added: u32,
    pub modified: u32,
    pub deleted: u32,
}

impl GitSummary {
    #[must_use]
    pub const fn is_clean(self) -> bool {
        self.added == 0 && self.modified == 0 && self.deleted == 0
    }
}

/// Host node in the sidebar tree (`hosts > projects > workspaces`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HostRecord {
    pub id: SharedString,
    pub name: SharedString,
    pub kind: HostKind,
    pub connected: bool,
}

/// Project node nested under a host.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ProjectRecord {
    pub id: SharedString,
    pub host_id: SharedString,
    pub name: SharedString,
    pub collapsed: bool,
}

/// Workspace leaf record.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct WorkspaceRecord {
    pub id: SharedString,
    pub host_id: SharedString,
    pub host_kind: HostKind,
    pub project_id: SharedString,
    pub name: SharedString,
    pub path: Option<SharedString>,
    pub kind: WorkspaceEntryKind,
    pub branch: Option<SharedString>,
    pub git_summary: Option<GitSummary>,
    pub unread_count: usize,
    pub pinned: bool,
    pub archived: bool,
    pub agent_status: AgentStatus,
}

/// Complete sidebar tree snapshot produced by a [`WorkspaceDataSource`].
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct WorkspaceTreeSnapshot {
    pub hosts: Vec<HostRecord>,
    pub projects: Vec<ProjectRecord>,
    pub workspaces: Vec<WorkspaceRecord>,
}

/// Source of host/project/workspace records for the left sidebar.
pub trait WorkspaceDataSource: Send + Sync {
    fn load_snapshot(&self) -> WorkspaceTreeSnapshot;
}

/// Adapter backed by `orca-state`'s persisted [`WorkspaceCatalogSnapshot`].
#[derive(Clone, Debug)]
pub struct OrcaStateDataSource {
    snapshot: WorkspaceTreeSnapshot,
}

impl OrcaStateDataSource {
    #[must_use]
    pub fn from_catalog(catalog: &WorkspaceCatalogSnapshot) -> Self {
        Self {
            snapshot: project_catalog_to_tree(catalog),
        }
    }

    #[must_use]
    pub fn from_loaded_state(state: &LoadedProfileState) -> Self {
        Self::from_catalog(&state.catalog)
    }

    #[must_use]
    pub fn snapshot(&self) -> &WorkspaceTreeSnapshot {
        &self.snapshot
    }
}

impl WorkspaceDataSource for OrcaStateDataSource {
    fn load_snapshot(&self) -> WorkspaceTreeSnapshot {
        self.snapshot.clone()
    }
}

fn classify_host(host_id: &str, connection_id: Option<&str>) -> (HostKind, String) {
    if let Ok(parsed) = orca_core::ids::HostId::parse_raw(host_id) {
        match parsed {
            orca_core::ids::ParsedHostId::Ssh { target_id, .. } => {
                return (HostKind::Ssh, target_id);
            }
            orca_core::ids::ParsedHostId::Runtime { environment_id, .. } => {
                let lower = environment_id.to_ascii_lowercase();
                if lower.starts_with("wsl") || lower.contains("wsl:") {
                    let name = environment_id
                        .split_once(':')
                        .map_or(environment_id.as_str(), |(_, rest)| rest);
                    return (HostKind::Wsl, format!("WSL · {name}"));
                }
                return (HostKind::Ssh, environment_id);
            }
            orca_core::ids::ParsedHostId::Local { .. } => {}
        }
    }
    let lower = host_id.to_ascii_lowercase();
    if lower.starts_with("wsl") || lower.contains(":wsl:") || lower.contains("wsl:") {
        let name = host_id
            .split_once(':')
            .map_or(host_id, |(_, rest)| rest)
            .to_owned();
        return (HostKind::Wsl, format!("WSL · {name}"));
    }
    if let Some(conn) = connection_id
        && !conn.is_empty()
    {
        let conn_lower = conn.to_ascii_lowercase();
        if conn_lower.starts_with("wsl") {
            return (HostKind::Wsl, format!("WSL · {conn}"));
        }
        return (HostKind::Ssh, conn.to_owned());
    }
    (HostKind::Local, "Local".to_owned())
}

fn str_field(value: &Value, key: &str) -> Option<String> {
    value
        .get(key)
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .map(str::to_owned)
}

fn bool_field(value: &Value, key: &str) -> bool {
    value.get(key).and_then(Value::as_bool).unwrap_or(false)
}

fn project_catalog_to_tree(catalog: &WorkspaceCatalogSnapshot) -> WorkspaceTreeSnapshot {
    let mut hosts: BTreeMap<String, HostRecord> = BTreeMap::new();
    let mut ensure_host = |id: &str, kind: HostKind, name: String| -> SharedString {
        let entry = hosts.entry(id.to_owned()).or_insert_with(|| HostRecord {
            id: SharedString::from(id.to_owned()),
            name: SharedString::from(name),
            kind,
            connected: true,
        });
        entry.id.clone()
    };

    for target in &catalog.ssh_targets {
        if let Some(id) = str_field(target, "id") {
            let host_id = if id.starts_with("ssh:") {
                id
            } else {
                format!("ssh:{id}")
            };
            let label = str_field(target, "label")
                .or_else(|| str_field(target, "name"))
                .or_else(|| str_field(target, "host"))
                .unwrap_or_else(|| host_id.clone());
            ensure_host(&host_id, HostKind::Ssh, label);
        }
    }

    let repo_map: HashMap<&str, (&str, Option<&str>)> = catalog
        .repos
        .iter()
        .map(|repo| {
            let name = repo.display_name.as_deref().unwrap_or(repo.id.as_str());
            let conn = repo.connection_id.as_ref().and_then(|c| c.as_deref());
            (repo.id.as_str(), (name, conn))
        })
        .collect();

    let group_meta: HashMap<&str, (&str, bool)> = catalog
        .project_groups
        .iter()
        .map(|g| (g.id.as_str(), (g.name.as_str(), g.is_collapsed)))
        .collect();

    let mut projects: BTreeMap<(String, String), ProjectRecord> = BTreeMap::new();
    let mut ensure_project =
        |host_id: &SharedString, proj_id: &str, name: &str, collapsed: bool| {
            projects
                .entry((host_id.to_string(), proj_id.to_owned()))
                .or_insert_with(|| ProjectRecord {
                    id: SharedString::from(proj_id.to_owned()),
                    host_id: host_id.clone(),
                    name: SharedString::from(name.to_owned()),
                    collapsed,
                });
        };

    let mut workspaces =
        Vec::with_capacity(catalog.folder_workspaces.len() + catalog.worktree_meta.len());

    for folder in &catalog.folder_workspaces {
        let raw_host = folder
            .execution_host_id
            .as_ref()
            .and_then(|h| h.as_ref())
            .map(|h| h.as_str())
            .unwrap_or("local");
        let conn = folder.connection_id.as_ref().and_then(|c| c.as_deref());
        let (host_kind, host_label) = classify_host(raw_host, conn);
        let canonical_host_id = if matches!(host_kind, HostKind::Local) {
            "local".to_owned()
        } else {
            raw_host.to_owned()
        };
        let host_id = ensure_host(&canonical_host_id, host_kind, host_label);
        let (proj_name, collapsed) = group_meta
            .get(folder.project_group_id.as_str())
            .copied()
            .unwrap_or(("Folders", false));
        ensure_project(&host_id, &folder.project_group_id, proj_name, collapsed);

        let kind = if conn.is_some() {
            WorkspaceEntryKind::RemoteWorkspace
        } else {
            WorkspaceEntryKind::Folder
        };
        workspaces.push(WorkspaceRecord {
            id: SharedString::from(folder.id.clone()),
            host_id,
            host_kind,
            project_id: SharedString::from(folder.project_group_id.clone()),
            name: SharedString::from(folder.name.clone()),
            path: Some(SharedString::from(folder.folder_path.clone())),
            kind,
            // Folder workspaces never assume git metadata.
            branch: None,
            git_summary: None,
            unread_count: usize::from(folder.is_unread),
            pinned: folder.is_pinned,
            archived: folder.is_archived,
            agent_status: AgentStatus::Idle,
        });
    }

    for (wt_id, meta) in &catalog.worktree_meta {
        let parsed = WorktreeId::split_raw(wt_id);
        let (repo_id, wt_path) = match &parsed {
            Some(p) => (p.repo_id.as_str(), Some(p.worktree_path.as_str())),
            None => ("default", None),
        };
        let (repo_name, repo_conn) = repo_map
            .get(repo_id)
            .map(|(n, c)| (n.to_string(), *c))
            .unwrap_or_else(|| {
                (
                    file_name_tail(repo_id).unwrap_or_else(|| repo_id.to_owned()),
                    None,
                )
            });
        let raw_host = str_field(meta, "hostId").unwrap_or_else(|| "local".to_owned());
        let (host_kind, host_label) = classify_host(&raw_host, repo_conn);
        let canonical_host_id = if matches!(host_kind, HostKind::Local) {
            "local".to_owned()
        } else {
            raw_host
        };
        let host_id = ensure_host(&canonical_host_id, host_kind, host_label);
        ensure_project(&host_id, repo_id, &repo_name, false);

        let kind = if meta.get("ephemeralVmCheckoutMode").is_some() {
            WorkspaceEntryKind::EphemeralVm
        } else if repo_conn.is_some() {
            WorkspaceEntryKind::RemoteWorkspace
        } else {
            WorkspaceEntryKind::GitWorktree
        };
        let display_name = str_field(meta, "displayName")
            .or_else(|| wt_path.and_then(file_name_tail))
            .unwrap_or_else(|| wt_id.clone());
        let branch = str_field(meta, "branch").or_else(|| {
            if matches!(kind, WorkspaceEntryKind::GitWorktree) {
                str_field(meta, "branchName")
            } else {
                None
            }
        });
        workspaces.push(WorkspaceRecord {
            id: SharedString::from(wt_id.clone()),
            host_id,
            host_kind,
            project_id: SharedString::from(repo_id.to_owned()),
            name: SharedString::from(display_name),
            path: wt_path.map(|p| SharedString::from(p.to_owned())),
            kind,
            branch: branch.map(|b| SharedString::from(short_branch(&b).to_owned())),
            git_summary: None,
            unread_count: usize::from(bool_field(meta, "isUnread")),
            pinned: bool_field(meta, "isPinned"),
            archived: bool_field(meta, "isArchived"),
            agent_status: AgentStatus::Idle,
        });
    }

    let mut host_list: Vec<HostRecord> = hosts.into_values().collect();
    host_list.sort_by(|a, b| a.kind.cmp(&b.kind).then_with(|| a.name.cmp(&b.name)));
    let project_list: Vec<ProjectRecord> = projects.into_values().collect();

    WorkspaceTreeSnapshot {
        hosts: host_list,
        projects: project_list,
        workspaces,
    }
}

pub(crate) fn short_branch(branch: &str) -> &str {
    branch.strip_prefix("refs/heads/").unwrap_or(branch)
}

pub(crate) fn file_name_tail(path: &str) -> Option<String> {
    path.rsplit(['/', '\\'])
        .find(|seg| !seg.is_empty())
        .map(str::to_owned)
}

/// Synthetic fixture data source for screenshots, tests, and benchmarks.
/// Never touches real user data or the filesystem.
#[derive(Clone, Debug)]
pub struct FixtureDataSource {
    snapshot: WorkspaceTreeSnapshot,
}

impl FixtureDataSource {
    #[must_use]
    pub fn from_snapshot(snapshot: WorkspaceTreeSnapshot) -> Self {
        Self { snapshot }
    }

    /// Balanced demo fixture showcasing Local, SSH, and WSL hosts, git worktrees,
    /// plain folder workspaces, unread counts, and active agent spinners.
    #[must_use]
    pub fn demo() -> Self {
        let hosts = vec![
            HostRecord {
                id: "local".into(),
                name: "Local".into(),
                kind: HostKind::Local,
                connected: true,
            },
            HostRecord {
                id: "ssh:prod-eu".into(),
                name: "prod-eu-1".into(),
                kind: HostKind::Ssh,
                connected: true,
            },
            HostRecord {
                id: "wsl:Ubuntu-24.04".into(),
                name: "Ubuntu-24.04".into(),
                kind: HostKind::Wsl,
                connected: true,
            },
        ];

        let projects = vec![
            ProjectRecord {
                id: "proj-orca".into(),
                host_id: "local".into(),
                name: "orca".into(),
                collapsed: false,
            },
            ProjectRecord {
                id: "proj-notes".into(),
                host_id: "local".into(),
                name: "notes".into(),
                collapsed: false,
            },
            ProjectRecord {
                id: "proj-cloud".into(),
                host_id: "ssh:prod-eu".into(),
                name: "orca-cloud".into(),
                collapsed: false,
            },
            ProjectRecord {
                id: "proj-linux".into(),
                host_id: "wsl:Ubuntu-24.04".into(),
                name: "kernel-tools".into(),
                collapsed: false,
            },
        ];

        let workspaces = vec![
            WorkspaceRecord {
                id: "ws-t74a".into(),
                host_id: "local".into(),
                host_kind: HostKind::Local,
                project_id: "proj-orca".into(),
                name: "rust-t74a-workbench".into(),
                path: Some("/demo/orca/rust-t74a-workbench".into()),
                kind: WorkspaceEntryKind::GitWorktree,
                branch: Some("kdbhalala/rust-t74a-workbench".into()),
                git_summary: Some(GitSummary {
                    added: 6,
                    modified: 2,
                    deleted: 0,
                }),
                unread_count: 0,
                pinned: true,
                archived: false,
                agent_status: AgentStatus::Working { spinner_frame: 1 },
            },
            WorkspaceRecord {
                id: "ws-t15".into(),
                host_id: "local".into(),
                host_kind: HostKind::Local,
                project_id: "proj-orca".into(),
                name: "rust-t15-terminal".into(),
                path: Some("/demo/orca/rust-t15-terminal".into()),
                kind: WorkspaceEntryKind::GitWorktree,
                branch: Some("kdbhalala/rust-t15-terminal".into()),
                git_summary: Some(GitSummary {
                    added: 1,
                    modified: 4,
                    deleted: 1,
                }),
                unread_count: 2,
                pinned: false,
                archived: false,
                agent_status: AgentStatus::NeedsAttention,
            },
            WorkspaceRecord {
                id: "ws-main".into(),
                host_id: "local".into(),
                host_kind: HostKind::Local,
                project_id: "proj-orca".into(),
                name: "main".into(),
                path: Some("/demo/orca/main".into()),
                kind: WorkspaceEntryKind::GitWorktree,
                branch: Some("main".into()),
                git_summary: Some(GitSummary::default()),
                unread_count: 0,
                pinned: false,
                archived: false,
                agent_status: AgentStatus::Idle,
            },
            WorkspaceRecord {
                id: "ws-docs".into(),
                host_id: "local".into(),
                host_kind: HostKind::Local,
                project_id: "proj-notes".into(),
                name: "design-docs".into(),
                path: Some("/demo/notes/design-docs".into()),
                kind: WorkspaceEntryKind::Folder,
                branch: None,
                git_summary: None,
                unread_count: 1,
                pinned: false,
                archived: false,
                agent_status: AgentStatus::Idle,
            },
            WorkspaceRecord {
                id: "ws-scratch".into(),
                host_id: "local".into(),
                host_kind: HostKind::Local,
                project_id: "proj-notes".into(),
                name: "scratchpad".into(),
                path: Some("/demo/notes/scratchpad".into()),
                kind: WorkspaceEntryKind::Folder,
                branch: None,
                git_summary: None,
                unread_count: 0,
                pinned: false,
                archived: false,
                agent_status: AgentStatus::Working { spinner_frame: 4 },
            },
            WorkspaceRecord {
                id: "ws-relay".into(),
                host_id: "ssh:prod-eu".into(),
                host_kind: HostKind::Ssh,
                project_id: "proj-cloud".into(),
                name: "relay-edge".into(),
                path: Some("/srv/orca/relay-edge".into()),
                kind: WorkspaceEntryKind::GitWorktree,
                branch: Some("feat/quic-keepalive".into()),
                git_summary: Some(GitSummary {
                    added: 3,
                    modified: 1,
                    deleted: 2,
                }),
                unread_count: 0,
                pinned: false,
                archived: false,
                agent_status: AgentStatus::Working { spinner_frame: 2 },
            },
            WorkspaceRecord {
                id: "ws-wsl-build".into(),
                host_id: "wsl:Ubuntu-24.04".into(),
                host_kind: HostKind::Wsl,
                project_id: "proj-linux".into(),
                name: "glibc-smoke".into(),
                path: Some("/home/dev/kernel-tools/glibc-smoke".into()),
                kind: WorkspaceEntryKind::Folder,
                branch: None,
                git_summary: None,
                unread_count: 0,
                pinned: false,
                archived: false,
                agent_status: AgentStatus::Idle,
            },
        ];

        Self {
            snapshot: WorkspaceTreeSnapshot {
                hosts,
                projects,
                workspaces,
            },
        }
    }

    /// Generates `workspace_count` synthetic workspaces with `active_agents` working spinners.
    #[must_use]
    pub fn benchmark(workspace_count: usize, active_agents: usize) -> Self {
        let hosts = vec![
            HostRecord {
                id: "local".into(),
                name: "Local".into(),
                kind: HostKind::Local,
                connected: true,
            },
            HostRecord {
                id: "ssh:build-01".into(),
                name: "build-01".into(),
                kind: HostKind::Ssh,
                connected: true,
            },
            HostRecord {
                id: "wsl:Ubuntu".into(),
                name: "Ubuntu".into(),
                kind: HostKind::Wsl,
                connected: true,
            },
        ];

        let projects_per_host = 4usize;
        let mut projects = Vec::with_capacity(hosts.len() * projects_per_host);
        for host in &hosts {
            for p in 0..projects_per_host {
                projects.push(ProjectRecord {
                    id: SharedString::from(format!("{}-proj-{p}", host.id)),
                    host_id: host.id.clone(),
                    name: SharedString::from(format!("project-{p:02}")),
                    collapsed: false,
                });
            }
        }

        let mut workspaces = Vec::with_capacity(workspace_count);
        for i in 0..workspace_count {
            let proj = &projects[i % projects.len()];
            let host_kind = match proj.host_id.as_ref() {
                h if h.starts_with("ssh:") => HostKind::Ssh,
                h if h.starts_with("wsl:") => HostKind::Wsl,
                _ => HostKind::Local,
            };
            let is_folder = i % 5 == 0;
            let agent_status = if i < active_agents {
                AgentStatus::Working {
                    spinner_frame: (i % 8) as u8,
                }
            } else {
                AgentStatus::Idle
            };
            workspaces.push(WorkspaceRecord {
                id: SharedString::from(format!("ws-{i:04}")),
                host_id: proj.host_id.clone(),
                host_kind,
                project_id: proj.id.clone(),
                name: SharedString::from(format!("workspace-{i:04}")),
                path: Some(SharedString::from(format!("/demo/{}/ws-{i:04}", proj.name))),
                kind: if is_folder {
                    WorkspaceEntryKind::Folder
                } else {
                    WorkspaceEntryKind::GitWorktree
                },
                branch: if is_folder {
                    None
                } else {
                    Some(SharedString::from(format!("feat/task-{i:04}")))
                },
                git_summary: if is_folder {
                    None
                } else {
                    Some(GitSummary {
                        added: (i % 5) as u32,
                        modified: (i % 3) as u32,
                        deleted: 0,
                    })
                },
                unread_count: if i % 17 == 0 { 1 + (i % 3) } else { 0 },
                pinned: i == 0,
                archived: false,
                agent_status,
            });
        }

        Self {
            snapshot: WorkspaceTreeSnapshot {
                hosts,
                projects,
                workspaces,
            },
        }
    }
}

impl WorkspaceDataSource for FixtureDataSource {
    fn load_snapshot(&self) -> WorkspaceTreeSnapshot {
        self.snapshot.clone()
    }
}
