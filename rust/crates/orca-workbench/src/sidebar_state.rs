//! Reactive per-ID sidebar state so an agent-status tick on one workspace
//! notifies and repaints only that row entity.

use std::collections::{HashMap, HashSet};
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use gpui::{App, AppContext as _, Entity, SharedString};

use crate::data_source::{
    AgentStatus, HostRecord, ProjectRecord, WorkspaceDataSource, WorkspaceRecord,
    WorkspaceTreeSnapshot,
};

/// Flattened row entry consumed by GPUI's `uniform_list`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SidebarRow {
    HostHeader {
        host_id: SharedString,
        name: SharedString,
        kind: crate::data_source::HostKind,
        connected: bool,
        workspace_count: usize,
        collapsed: bool,
    },
    ProjectHeader {
        host_id: SharedString,
        project_id: SharedString,
        name: SharedString,
        workspace_count: usize,
        collapsed: bool,
    },
    Workspace {
        workspace_id: SharedString,
    },
}

/// Per-workspace reactive entity state. Updating this notifies only observers
/// subscribed to this single workspace's `Entity`.
#[derive(Clone, Debug)]
pub struct WorkspaceRowState {
    pub record: WorkspaceRecord,
    pub selected: bool,
    pub tick_count: u64,
}

/// Shared render/notify counter used by tests and benchmarks to verify
/// per-ID observation isolation.
#[derive(Clone, Debug, Default)]
pub struct RowRenderStats {
    notify_count: Arc<AtomicUsize>,
    render_count: Arc<AtomicUsize>,
}

impl RowRenderStats {
    pub fn record_notify(&self) {
        self.notify_count.fetch_add(1, Ordering::Relaxed);
    }

    pub fn record_render(&self) {
        self.render_count.fetch_add(1, Ordering::Relaxed);
    }

    #[must_use]
    pub fn notify_count(&self) -> usize {
        self.notify_count.load(Ordering::Relaxed)
    }

    #[must_use]
    pub fn render_count(&self) -> usize {
        self.render_count.load(Ordering::Relaxed)
    }

    pub fn reset(&self) {
        self.notify_count.store(0, Ordering::Relaxed);
        self.render_count.store(0, Ordering::Relaxed);
    }
}

/// Pure collapse + flattening model over a [`WorkspaceTreeSnapshot`].
#[derive(Clone, Debug)]
pub struct SidebarTree {
    pub hosts: Vec<HostRecord>,
    pub projects: Vec<ProjectRecord>,
    pub workspaces: Vec<WorkspaceRecord>,
    pub collapsed_hosts: HashSet<SharedString>,
    pub collapsed_projects: HashSet<(SharedString, SharedString)>,
}

impl SidebarTree {
    #[must_use]
    pub fn from_snapshot(snapshot: WorkspaceTreeSnapshot) -> Self {
        let mut collapsed_projects = HashSet::new();
        for p in &snapshot.projects {
            if p.collapsed {
                collapsed_projects.insert((p.host_id.clone(), p.id.clone()));
            }
        }
        Self {
            hosts: snapshot.hosts,
            projects: snapshot.projects,
            workspaces: snapshot.workspaces,
            collapsed_hosts: HashSet::new(),
            collapsed_projects,
        }
    }

    pub fn toggle_host(&mut self, host_id: &SharedString) -> bool {
        if self.collapsed_hosts.remove(host_id) {
            false
        } else {
            self.collapsed_hosts.insert(host_id.clone());
            true
        }
    }

    pub fn toggle_project(&mut self, host_id: &SharedString, project_id: &SharedString) -> bool {
        let key = (host_id.clone(), project_id.clone());
        if self.collapsed_projects.remove(&key) {
            false
        } else {
            self.collapsed_projects.insert(key);
            true
        }
    }

    #[must_use]
    pub fn flatten(&self) -> Vec<SidebarRow> {
        let mut ws_by_project: HashMap<(&str, &str), Vec<&WorkspaceRecord>> = HashMap::new();
        let mut ws_count_by_host: HashMap<&str, usize> = HashMap::new();
        for ws in &self.workspaces {
            if ws.archived {
                continue;
            }
            ws_by_project
                .entry((ws.host_id.as_ref(), ws.project_id.as_ref()))
                .or_default()
                .push(ws);
            *ws_count_by_host.entry(ws.host_id.as_ref()).or_insert(0) += 1;
        }

        let mut rows =
            Vec::with_capacity(self.hosts.len() + self.projects.len() + self.workspaces.len());
        for host in &self.hosts {
            let host_collapsed = self.collapsed_hosts.contains(&host.id);
            let host_ws_count = ws_count_by_host.get(host.id.as_ref()).copied().unwrap_or(0);
            rows.push(SidebarRow::HostHeader {
                host_id: host.id.clone(),
                name: host.name.clone(),
                kind: host.kind,
                connected: host.connected,
                workspace_count: host_ws_count,
                collapsed: host_collapsed,
            });
            if host_collapsed {
                continue;
            }

            for project in self.projects.iter().filter(|p| p.host_id == host.id) {
                let proj_key = (host.id.clone(), project.id.clone());
                let proj_collapsed = self.collapsed_projects.contains(&proj_key);
                let items = ws_by_project
                    .get(&(host.id.as_ref(), project.id.as_ref()))
                    .map(Vec::as_slice)
                    .unwrap_or(&[]);
                rows.push(SidebarRow::ProjectHeader {
                    host_id: host.id.clone(),
                    project_id: project.id.clone(),
                    name: project.name.clone(),
                    workspace_count: items.len(),
                    collapsed: proj_collapsed,
                });
                if proj_collapsed {
                    continue;
                }
                for ws in items {
                    rows.push(SidebarRow::Workspace {
                        workspace_id: ws.id.clone(),
                    });
                }
            }
        }
        rows
    }
}

/// Entity-indexed workspace store where each workspace row owns an independent
/// `Entity<WorkspaceRowState>`. The structural `flat_rows` entity only changes
/// when hosts/projects collapse or workspaces are added/removed.
pub struct SidebarModel {
    pub tree: SidebarTree,
    pub flat_rows: Entity<Vec<SidebarRow>>,
    pub row_states: HashMap<SharedString, Entity<WorkspaceRowState>>,
    pub active_workspace_id: Option<SharedString>,
    pub active_agent_ids: Vec<SharedString>,
}

impl SidebarModel {
    #[must_use]
    pub fn from_source(source: &dyn WorkspaceDataSource, cx: &mut App) -> Self {
        let tree = SidebarTree::from_snapshot(source.load_snapshot());
        let rows = tree.flatten();
        let active_workspace_id = tree.workspaces.first().map(|w| w.id.clone());
        let mut row_states = HashMap::with_capacity(tree.workspaces.len());
        let mut active_agent_ids = Vec::new();
        for ws in &tree.workspaces {
            let selected = active_workspace_id.as_ref() == Some(&ws.id);
            if ws.agent_status.is_working() {
                active_agent_ids.push(ws.id.clone());
            }
            let record = ws.clone();
            let entity = cx.new(|_| WorkspaceRowState {
                record,
                selected,
                tick_count: 0,
            });
            row_states.insert(ws.id.clone(), entity);
        }
        let flat_rows = cx.new(|_| rows);
        Self {
            tree,
            flat_rows,
            row_states,
            active_workspace_id,
            active_agent_ids,
        }
    }

    /// Selects a workspace by notifying only the previously selected row and the newly selected row.
    pub fn select_workspace(&mut self, next_id: SharedString, cx: &mut App) {
        if self.active_workspace_id.as_ref() == Some(&next_id) {
            return;
        }
        if let Some(prev) = self.active_workspace_id.take()
            && let Some(entity) = self.row_states.get(&prev)
        {
            entity.update(cx, |state, cx| {
                state.selected = false;
                cx.notify();
            });
        }
        if let Some(entity) = self.row_states.get(&next_id) {
            entity.update(cx, |state, cx| {
                state.selected = true;
                cx.notify();
            });
        }
        self.active_workspace_id = Some(next_id);
    }

    /// Updates a single workspace's agent status. Notifies ONLY that workspace's entity.
    pub fn set_agent_status(&mut self, workspace_id: &str, status: AgentStatus, cx: &mut App) {
        let Some(entity) = self.row_states.get(workspace_id).cloned() else {
            return;
        };
        let is_working = status.is_working();
        entity.update(cx, |state, cx| {
            state.record.agent_status = status;
            state.tick_count = state.tick_count.saturating_add(1);
            cx.notify();
        });
        if is_working {
            if !self
                .active_agent_ids
                .iter()
                .any(|id| id.as_ref() == workspace_id)
            {
                self.active_agent_ids
                    .push(SharedString::from(workspace_id.to_owned()));
            }
        } else {
            self.active_agent_ids
                .retain(|id| id.as_ref() != workspace_id);
        }
    }

    /// Advances the spinner frame on a single workspace only.
    pub fn tick_agent_spinner(&self, workspace_id: &str, cx: &mut App) -> bool {
        let Some(entity) = self.row_states.get(workspace_id) else {
            return false;
        };
        entity.update(cx, |state, cx| {
            if !state.record.agent_status.is_working() {
                return false;
            }
            state.record.agent_status.advance_spinner();
            state.tick_count = state.tick_count.saturating_add(1);
            cx.notify();
            true
        })
    }

    /// Advances spinner frames on all currently working workspaces (O(active_agents), never O(N)).
    pub fn tick_active_spinners(&self, cx: &mut App) -> usize {
        let mut ticked = 0usize;
        for id in &self.active_agent_ids {
            if self.tick_agent_spinner(id.as_ref(), cx) {
                ticked += 1;
            }
        }
        ticked
    }

    pub fn toggle_host(&mut self, host_id: &SharedString, cx: &mut App) {
        self.tree.toggle_host(host_id);
        let rows = self.tree.flatten();
        self.flat_rows.update(cx, |slot, cx| {
            *slot = rows;
            cx.notify();
        });
    }

    pub fn toggle_project(
        &mut self,
        host_id: &SharedString,
        project_id: &SharedString,
        cx: &mut App,
    ) {
        self.tree.toggle_project(host_id, project_id);
        let rows = self.tree.flatten();
        self.flat_rows.update(cx, |slot, cx| {
            *slot = rows;
            cx.notify();
        });
    }

    /// Updates a single workspace's agent status ONLY when it changed.
    /// Returns `(row_changed, running_count_changed)`.
    pub fn set_agent_status_if_changed(
        &mut self,
        workspace_id: &str,
        status: AgentStatus,
        cx: &mut App,
    ) -> (bool, bool) {
        let Some(entity) = self.row_states.get(workspace_id).cloned() else {
            return (false, false);
        };
        // Ignores the spinner frame, so a repeated `working` does not repaint.
        let row_changed = std::mem::discriminant(&entity.read(cx).record.agent_status)
            != std::mem::discriminant(&status);
        let prev_count = self.active_agent_ids.len();
        let is_working = status.is_working();
        if row_changed {
            entity.update(cx, |state, cx| {
                state.record.agent_status = status;
                state.tick_count = state.tick_count.saturating_add(1);
                cx.notify();
            });
        }
        if is_working {
            if !self
                .active_agent_ids
                .iter()
                .any(|id| id.as_ref() == workspace_id)
            {
                self.active_agent_ids
                    .push(SharedString::from(workspace_id.to_owned()));
            }
        } else {
            self.active_agent_ids
                .retain(|id| id.as_ref() != workspace_id);
        }
        (row_changed, self.active_agent_ids.len() != prev_count)
    }

    /// Updates a single workspace's unread count ONLY when it changed.
    /// Returns `true` if the row (and thus badge) changed.
    pub fn set_unread_count_if_changed(
        &mut self,
        workspace_id: &str,
        count: usize,
        cx: &mut gpui::Context<Self>,
    ) -> bool {
        let Some(entity) = self.row_states.get(workspace_id).cloned() else {
            return false;
        };
        if entity.read(cx).record.unread_count == count {
            return false;
        }
        entity.update(cx, |state, cx| {
            state.record.unread_count = count;
            cx.notify();
        });
        cx.notify();
        true
    }

    /// Updates a single workspace's agent status and notifies `SidebarModel` so tray/badge update.
    pub fn update_agent_status(
        &mut self,
        workspace_id: &str,
        status: AgentStatus,
        cx: &mut gpui::Context<Self>,
    ) {
        let (_, count_changed) = self.set_agent_status_if_changed(workspace_id, status, cx);
        if count_changed {
            cx.notify();
        }
    }

    /// Updates a single workspace's unread count and notifies `SidebarModel` so tray/badge update.
    pub fn set_unread_count(
        &mut self,
        workspace_id: &str,
        count: usize,
        cx: &mut gpui::Context<Self>,
    ) {
        let Some(entity) = self.row_states.get(workspace_id).cloned() else {
            return;
        };
        entity.update(cx, |state, cx| {
            state.record.unread_count = count;
            cx.notify();
        });
        cx.notify();
    }

    /// Removes a workspace from the tree and row map, selecting a neighbor if it was active.
    pub fn remove_workspace(
        &mut self,
        workspace_id: &str,
        cx: &mut gpui::Context<Self>,
    ) -> Option<SharedString> {
        let prev_idx = self
            .tree
            .workspaces
            .iter()
            .position(|w| w.id.as_ref() == workspace_id);
        self.tree
            .workspaces
            .retain(|w| w.id.as_ref() != workspace_id);
        self.row_states.remove(workspace_id);
        self.active_agent_ids
            .retain(|id| id.as_ref() != workspace_id);
        let rows = self.tree.flatten();
        self.flat_rows.update(cx, |slot, cx| {
            *slot = rows;
            cx.notify();
        });
        let was_active = self.active_workspace_id.as_deref() == Some(workspace_id);
        if was_active {
            self.active_workspace_id = prev_idx
                .and_then(|idx| {
                    self.tree
                        .workspaces
                        .get(idx)
                        .or_else(|| self.tree.workspaces.get(idx.saturating_sub(1)))
                })
                .map(|w| w.id.clone());
            if let Some(next_id) = &self.active_workspace_id
                && let Some(entity) = self.row_states.get(next_id)
            {
                entity.update(cx, |state, cx| {
                    state.selected = true;
                    cx.notify();
                });
            }
        }
        cx.notify();
        self.active_workspace_id.clone()
    }

    #[must_use]
    pub fn row_entity(&self, workspace_id: &str) -> Option<Entity<WorkspaceRowState>> {
        self.row_states.get(workspace_id).cloned()
    }

    #[must_use]
    pub fn running_agent_count(&self) -> usize {
        self.active_agent_ids.len()
    }

    #[must_use]
    pub fn active_workspace_record(&self, cx: &App) -> Option<WorkspaceRecord> {
        let id = self.active_workspace_id.as_ref()?;
        self.row_states.get(id).map(|e| e.read(cx).record.clone())
    }
}
