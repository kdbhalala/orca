//! Per-workspace tab/split/terminal lifecycle, lazy spawning, process-tree termination,
//! and the new-tab agent launcher menu.

use std::collections::HashMap;
use std::path::PathBuf;

use gpui::{
    AnyElement, AnyView, App, AppContext as _, Context, Entity, Focusable as _,
    InteractiveElement as _, IntoElement, ParentElement as _, SharedString,
    StatefulInteractiveElement as _, Styled as _, Window, div, px,
};
use orca_terminal_view::{SplitTerminalView, TerminalSession, TerminalView};
use orca_ui::primitives::{PaneCard, PaneSurfacePolarity};
use orca_ui::{LucideIcon, OrcaTheme, icon};

use crate::agents::{self, InstalledAgent};
use crate::data_source::{HostKind, WorkspaceRecord};
use crate::right_sidebar::RightSidebarView;
use crate::tab_bar::TabGroupTreeView;
use crate::tab_groups::{
    GroupId, TabDropZone, TabGroupLayout, TabId, WorkbenchTab, WorkbenchTabKind,
};
use crate::tab_spawn::{default_shell_dir, make_split_for_dir, spawn_shell_or_error};

#[derive(Clone, Debug)]
pub struct PendingCloseTab {
    pub group_id: GroupId,
    pub tab_id: TabId,
    pub title: SharedString,
    pub agent_name: Option<SharedString>,
    /// A chat tab: closing it stops the agent in the chat.
    pub chat: bool,
}

pub(crate) struct WorkspaceTabState {
    pub layout: TabGroupLayout,
    pub terminal_views: HashMap<TabId, Entity<SplitTerminalView>>,
    pub editors: HashMap<TabId, Entity<orca_editor::Editor>>,
    pub custom_views: HashMap<TabId, AnyView>,
    pub agent_labels: HashMap<TabId, SharedString>,
    pub missing_error: Option<SharedString>,
    pub remote_sender: Option<tokio::sync::mpsc::UnboundedSender<crate::remote::Request>>,
    pub remote_root_label: Option<SharedString>,
    pub is_folder: bool,
}

impl TabGroupTreeView {
    /// Returns the currently focused `TerminalView` of the active tab, if any.
    #[must_use]
    pub fn active_terminal_view(&self, cx: &App) -> Option<Entity<TerminalView>> {
        let group = self.layout.groups.get(&self.layout.focused_group_id)?;
        let tab_id = group.active_tab_id?;
        if let Some(split) = self.terminal_views.get(&tab_id) {
            return split.read(cx).active_view();
        }
        self.custom_views
            .get(&tab_id)
            .and_then(|v| v.clone().downcast::<TerminalView>().ok())
    }

    /// Switches to `ws`, keeping outgoing terminals alive (hidden) and spawning lazily on first open.
    pub fn switch_workspace(
        &mut self,
        ws: Option<&WorkspaceRecord>,
        right: &Entity<RightSidebarView>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(ws) = ws else {
            return;
        };
        if self.active_workspace.as_ref() == Some(&ws.id) {
            return;
        }
        if let Some(prev_id) = self.active_workspace.take() {
            let stashed = WorkspaceTabState {
                layout: std::mem::replace(&mut self.layout, TabGroupLayout::single(Vec::new())),
                terminal_views: std::mem::take(&mut self.terminal_views),
                editors: std::mem::take(&mut self.editors),
                custom_views: std::mem::take(&mut self.custom_views),
                agent_labels: std::mem::take(&mut self.agent_labels),
                missing_error: self.active_missing_error.take(),
                remote_sender: self.active_remote_sender.take(),
                remote_root_label: self.active_remote_root_label.take(),
                is_folder: self.active_workspace_is_folder,
            };
            self.workspace_states.insert(prev_id, stashed);
        }

        self.active_workspace = Some(ws.id.clone());
        self.active_workspace_record = Some(ws.clone());
        self.active_workspace_is_folder = ws.kind.is_folder();
        self.active_workspace_path = ws.path.as_ref().map(|p| PathBuf::from(p.as_ref()));
        self.new_tab_menu_group = None;
        self.overflow_open_group = None;

        if let Some(restored) = self.workspace_states.remove(&ws.id) {
            self.layout = restored.layout;
            self.terminal_views = restored.terminal_views;
            self.editors = restored.editors;
            self.custom_views = restored.custom_views;
            self.agent_labels = restored.agent_labels;
            self.active_missing_error = restored.missing_error;
            self.active_remote_sender = restored.remote_sender;
            self.active_remote_root_label = restored.remote_root_label;
            self.sync_terminal_visibility(cx);
            if let Some(tx) = self.active_remote_sender.clone() {
                let root_label = self.active_remote_root_label.clone().unwrap_or_default();
                let is_folder = restored.is_folder;
                let _ = tx.send(crate::remote::Request::Files(root_label.to_string()));
                if !is_folder {
                    let _ = tx.send(crate::remote::Request::Git(
                        crate::right_sidebar::ScAction::Refresh,
                        String::new(),
                        false,
                    ));
                }
                right.update(cx, |r, cx| {
                    r.set_folder_workspace(is_folder, cx);
                    r.explorer.root_label = root_label;
                    r.remote = Some(tx);
                });
            }
            self.focus_active_terminal(window, cx);
            cx.notify();
            return;
        }

        if ws.host_kind == HostKind::Local
            && self.restore_tabs(
                ws.id.clone(),
                ws.path.as_deref().map(std::path::Path::new),
                window,
                cx,
            )
        {
            return;
        }
        let initial_tab = WorkbenchTab {
            id: 1,
            workspace_id: ws.id.clone(),
            title: "Terminal".into(),
            kind: WorkbenchTabKind::Terminal,
            dirty: false,
            pinned: false,
            has_activity: false,
        };
        self.layout = TabGroupLayout::single(vec![initial_tab]);
        self.spawn_into_tab(1, ws, right, window, cx);
        self.sync_terminal_visibility(cx);
        cx.notify();
    }

    /// Initializes the first workspace's tab state without stashing anything prior.
    pub fn bind_initial_workspace(
        &mut self,
        ws: &WorkspaceRecord,
        right: &Entity<RightSidebarView>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.active_workspace = Some(ws.id.clone());
        self.active_workspace_record = Some(ws.clone());
        self.active_workspace_is_folder = ws.kind.is_folder();
        self.active_workspace_path = ws.path.as_ref().map(|p| PathBuf::from(p.as_ref()));
        if ws.host_kind == HostKind::Local
            && self.restore_tabs(
                ws.id.clone(),
                ws.path.as_deref().map(std::path::Path::new),
                window,
                cx,
            )
        {
            return;
        }
        let tab_id = self
            .layout
            .groups
            .get(&self.layout.focused_group_id)
            .and_then(|g| g.active_tab_id)
            .unwrap_or(1);
        self.spawn_into_tab(tab_id, ws, right, window, cx);
        cx.notify();
    }

    fn spawn_into_tab(
        &mut self,
        tab_id: TabId,
        ws: &WorkspaceRecord,
        right: &Entity<RightSidebarView>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if ws.host_kind == HostKind::Ssh {
            let term = crate::remote::open(ws, right, cx);
            if let Some(cb) = &self.on_terminal_session {
                cb(term.read(cx).session(), ws.id.clone(), tab_id, 1);
            }
            let split = cx.new(|cx| SplitTerminalView::new(term.clone(), cx));
            self.terminal_views.insert(tab_id, split);
            self.active_remote_sender = right.read(cx).remote.clone();
            self.active_remote_root_label = Some(right.read(cx).explorer.root_label.clone());
            self.active_missing_error = None;
            let handle = term.read(cx).focus_handle(cx);
            window.focus(&handle, cx);
            return;
        }
        let Some(path_str) = ws.path.as_deref() else {
            self.active_missing_error =
                Some(SharedString::from("Workspace has no directory path."));
            return;
        };
        let path = PathBuf::from(path_str);
        if !path.is_dir() {
            self.active_missing_error = Some(SharedString::from(format!(
                "Folder not found: {}",
                path.display()
            )));
            return;
        }
        self.active_missing_error = None;
        let split = make_split_for_dir(
            path,
            ws.id.clone(),
            tab_id,
            self.on_terminal_session.clone(),
            self.initial_shell.take(),
            ws.host_kind == HostKind::Local,
            cx,
        );
        self.terminal_views.insert(tab_id, split.clone());
        if let Some(view) = split.read(cx).active_view() {
            let handle = view.read(cx).focus_handle(cx);
            window.focus(&handle, cx);
        }
    }

    /// Opens a new live shell tab in the current workspace.
    pub fn open_new_terminal_tab(
        &mut self,
        group_id: GroupId,
        right: &Entity<RightSidebarView>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.new_tab_menu_group = None;
        let ws_id = self
            .active_workspace
            .clone()
            .unwrap_or_else(|| "local".into());
        let tab_id = self.layout.add_tab(
            group_id,
            ws_id,
            "Terminal".into(),
            WorkbenchTabKind::Terminal,
        );
        if let Some(ws) = self.active_workspace_record.clone() {
            self.spawn_into_tab(tab_id, &ws, right, window, cx);
        } else {
            let cwd = default_shell_dir();
            let ws_id = self
                .active_workspace
                .clone()
                .unwrap_or_else(|| "local".into());
            let split = make_split_for_dir(
                cwd,
                ws_id,
                tab_id,
                self.on_terminal_session.clone(),
                None,
                true,
                cx,
            );
            self.terminal_views.insert(tab_id, split.clone());
            if let Some(view) = split.read(cx).active_view() {
                let handle = view.read(cx).focus_handle(cx);
                window.focus(&handle, cx);
            }
        }
        self.sync_terminal_visibility(cx);
        cx.notify();
    }

    /// Starts an installed agent directly (no shell string) in a new labeled tab.
    pub fn open_agent_tab(
        &mut self,
        group_id: GroupId,
        agent: InstalledAgent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.new_tab_menu_group = None;
        let ws_id = self
            .active_workspace
            .clone()
            .unwrap_or_else(|| "local".into());
        let cwd = match self.active_workspace_path.clone() {
            Some(p) if p.is_dir() => p,
            Some(p) => {
                self.active_missing_error = Some(SharedString::from(format!(
                    "Folder not found: {}",
                    p.display()
                )));
                cx.notify();
                return;
            }
            None => default_shell_dir(),
        };
        let label = SharedString::from(agent.spec.display_name);
        let ws_id_for_session = ws_id.clone();
        let tab_id =
            self.layout
                .add_tab(group_id, ws_id, label.clone(), WorkbenchTabKind::Terminal);
        let args: Vec<String> = agent
            .spec
            .default_args
            .iter()
            .map(|s| (*s).to_owned())
            .collect();
        let spawned = orca_terminal_view::in_workspace(&ws_id_for_session, || {
            TerminalSession::spawn_program_in_dir(
                &agent.path,
                &args,
                &cwd,
                120,
                36,
                orca_terminal_view::scrollback(),
            )
        });
        let session = match spawned {
            Ok(s) => s,
            Err(err) => {
                let fallback = TerminalSession::headless(120, 36, orca_terminal_view::scrollback());
                fallback.feed_bytes(
                    format!("Failed to start {}: {err}\r\n", agent.spec.display_name).as_bytes(),
                );
                fallback
            }
        };
        if let Some(cb) = &self.on_terminal_session {
            cb(&session, ws_id_for_session.clone(), tab_id, 1);
        }
        let term = cx.new(|cx| TerminalView::new(session, cx));
        let split_cwd = cwd.clone();
        let on_session = self.on_terminal_session.clone();
        let split = cx.new(|cx| {
            let mut s =
                SplitTerminalView::new(term.clone(), cx).with_session_factory(move |pane_id| {
                    let s = orca_terminal_view::in_workspace(&ws_id_for_session, || {
                        spawn_shell_or_error(&split_cwd)
                    });
                    if let Some(cb) = &on_session {
                        cb(&s, ws_id_for_session.clone(), tab_id, pane_id);
                    }
                    s
                });
            s.set_pane_title(1, label.clone());
            s
        });
        self.terminal_views.insert(tab_id, split);
        self.agent_labels.insert(tab_id, label);
        self.sync_terminal_visibility(cx);
        let handle = term.read(cx).focus_handle(cx);
        window.focus(&handle, cx);
        cx.notify();
    }

    pub fn focus_active_terminal(&self, window: &mut Window, cx: &mut App) {
        if let Some(view) = self.active_terminal_view(cx) {
            let handle = view.read(cx).focus_handle(cx);
            window.focus(&handle, cx);
        }
        self.focus_active_chat(window, cx);
    }

    /// Requests closing a tab. Editors with unsaved changes prompt in-place; terminals
    /// with a running command or agent emit `on_request_close_tab` if wired.
    pub fn request_close_tab(&mut self, group_id: GroupId, tab_id: TabId, cx: &mut Context<Self>) {
        if let Some(editor) = self.editors.get(&tab_id)
            && editor.read(cx).dirty()
        {
            if let Some(group) = self.layout.groups.get_mut(&group_id) {
                group.activate(tab_id);
            }
            editor.update(cx, |e, cx| {
                e.closing = true;
                cx.notify();
            });
            cx.notify();
            return;
        }
        if let Some(cb) = self.on_request_close_tab.clone()
            && self.confirm_running_close
            && self.tab_has_running_process(tab_id, cx)
        {
            let title = self
                .layout
                .groups
                .get(&group_id)
                .and_then(|g| g.tabs.iter().find(|t| t.id == tab_id))
                .map(|t| t.title.clone())
                .unwrap_or_else(|| "Terminal".into());
            let chat = self.chat(tab_id).is_some();
            let agent_name = self.agent_labels.get(&tab_id).cloned();
            cb(
                PendingCloseTab {
                    group_id,
                    tab_id,
                    title,
                    agent_name,
                    chat,
                },
                cx,
            );
            return;
        }
        self.force_close_tab(group_id, tab_id, cx);
    }

    /// Immediately closes a tab and starts background retirement of its process trees.
    pub fn force_close_tab(&mut self, group_id: GroupId, tab_id: TabId, cx: &mut Context<Self>) {
        let is_agent = self.agent_labels.remove(&tab_id).is_some();
        if let Some(split) = self.terminal_views.remove(&tab_id) {
            let views = split.read(cx).all_views();
            for v in &views {
                v.update(cx, |tv, cx| {
                    tv.session().clear_status();
                    tv.set_visible(false, cx);
                });
            }
            split.read(cx).terminate_all_async(is_agent, cx);
        }
        if let Some(view) = self.custom_views.remove(&tab_id) {
            match view.downcast::<TerminalView>() {
                Ok(term) => {
                    term.update(cx, |tv, cx| {
                        tv.session().clear_status();
                        tv.set_visible(false, cx);
                    });
                    term.read(cx).session().terminate_async(is_agent);
                }
                Err(view) => {
                    if let Ok(chat) = view.downcast::<crate::chat::ChatView>() {
                        self.close_chat(&chat, cx);
                    }
                }
            }
        }
        self.editors.remove(&tab_id);
        self.layout.close_tab(group_id, tab_id);
        self.sync_terminal_visibility(cx);
        cx.notify();
    }

    /// Checks whether a terminal tab has a running child process or live agent process.
    #[must_use]
    pub fn tab_has_running_process(&self, tab_id: TabId, cx: &App) -> bool {
        if let Some(chat) = self.chat(tab_id) {
            return chat.read(cx).busy();
        }
        let Some(split) = self.terminal_views.get(&tab_id) else {
            return false;
        };
        let is_agent = self.agent_labels.contains_key(&tab_id);
        let views = split.read(cx).all_views();
        if is_agent && views.iter().any(|v| !v.read(cx).session().is_exited()) {
            return true;
        }
        let pids: Vec<u32> = views
            .iter()
            .filter_map(|v| v.read(cx).session().pid())
            .collect();
        has_any_child_process(&pids)
    }

    /// Terminates and discards every terminal belonging to `workspace_id` without blocking UI.
    pub fn remove_workspace_state(&mut self, workspace_id: &str, cx: &mut Context<Self>) {
        if self.active_workspace.as_deref() == Some(workspace_id) {
            for (tab_id, split) in self.terminal_views.drain() {
                let is_agent = self.agent_labels.contains_key(&tab_id);
                split.read(cx).terminate_all_async(is_agent, cx);
            }
            self.editors.clear();
            let views = std::mem::take(&mut self.custom_views);
            self.close_chats(views, cx);
            self.agent_labels.clear();
            self.active_workspace = None;
            self.active_workspace_record = None;
            self.active_workspace_path = None;
            self.active_missing_error = None;
            self.active_remote_sender = None;
            self.active_remote_root_label = None;
            self.layout = TabGroupLayout::single(Vec::new());
            self.sync_terminal_visibility(cx);
            cx.notify();
        } else if let Some(state) = self.workspace_states.remove(workspace_id) {
            for (tab_id, split) in state.terminal_views {
                let is_agent = state.agent_labels.contains_key(&tab_id);
                split.read(cx).terminate_all_async(is_agent, cx);
            }
            self.close_chats(state.custom_views, cx);
        }
        self.forget_saved_workspace(workspace_id);
        cx.notify();
        if let Some(cb) = self.on_workspace_removed.clone() {
            cb(SharedString::from(workspace_id.to_owned()), cx);
        }
    }

    /// Terminates every live PTY across active and hidden workspaces using ONE snapshot `ps` read,
    /// ONE verification read, and ONE shared deadline.
    pub fn terminate_all_terminals(&self, cx: &App) {
        self.save_layout(cx, true);
        let mut items = Vec::new();
        for (&tab_id, split) in &self.terminal_views {
            let preserve_bg = !self.agent_labels.contains_key(&tab_id);
            items.extend(split.read(cx).collect_pty_items(preserve_bg, cx));
        }
        for state in self.workspace_states.values() {
            for (&tab_id, split) in &state.terminal_views {
                let preserve_bg = !state.agent_labels.contains_key(&tab_id);
                items.extend(split.read(cx).collect_pty_items(preserve_bg, cx));
            }
        }
        orca_terminal_view::retire_many(&items, orca_terminal_view::ROOT_SHELL_HANGUP_GRACE);
    }

    /// Counts dirty (unsaved) editor tabs in `workspace_id`, whether active or hidden.
    #[must_use]
    pub fn dirty_editor_count(&self, workspace_id: &str, cx: &App) -> usize {
        if self.active_workspace.as_deref() == Some(workspace_id) {
            self.editors.values().filter(|e| e.read(cx).dirty()).count()
        } else if let Some(state) = self.workspace_states.get(workspace_id) {
            state
                .editors
                .values()
                .filter(|e| e.read(cx).dirty())
                .count()
        } else {
            0
        }
    }

    /// Derives visibility for every terminal from layout state:
    /// visible iff the terminal belongs to the active tab of a group in the active workspace.
    pub fn sync_terminal_visibility(&self, cx: &mut App) {
        let active_tabs: std::collections::HashSet<TabId> = self
            .layout
            .groups
            .values()
            .filter_map(|g| g.active_tab_id)
            .collect();
        let active_updates: Vec<(Entity<TerminalView>, bool)> = self
            .terminal_views
            .iter()
            .flat_map(|(tab_id, split)| {
                let vis = active_tabs.contains(tab_id);
                split
                    .read(cx)
                    .all_views()
                    .into_iter()
                    .map(move |v| (v, vis))
            })
            .collect();
        let hidden_updates: Vec<Entity<TerminalView>> = self
            .workspace_states
            .values()
            .flat_map(|state| state.terminal_views.values())
            .flat_map(|split| split.read(cx).all_views())
            .collect();
        for (view, vis) in active_updates {
            view.update(cx, |v, cx| v.set_visible(vis, cx));
        }
        for view in hidden_updates {
            view.update(cx, |v, cx| v.set_visible(false, cx));
        }
    }

    /// Opens the `+` new-tab menu and scans installed agents once off the UI thread.
    pub fn open_new_tab_menu(&mut self, group_id: GroupId, cx: &mut Context<Self>) {
        self.new_tab_menu_group = Some(group_id);
        let is_ssh = self
            .active_workspace_record
            .as_ref()
            .is_some_and(|w| w.host_kind == HostKind::Ssh);
        if is_ssh {
            self.new_tab_agents = Some(Vec::new());
            return;
        }
        self.new_tab_agents = None;
        self.new_tab_agents_gen = self.new_tab_agents_gen.wrapping_add(1);
        let scan_gen = self.new_tab_agents_gen;
        let scan = cx.background_spawn(async move { agents::detect_installed() });
        cx.spawn(async move |weak, cx| {
            let list = scan.await;
            let _ = weak.update(cx, |this, cx| {
                if this.new_tab_agents_gen == scan_gen && this.new_tab_menu_group == Some(group_id)
                {
                    this.new_tab_agents = Some(list);
                    cx.notify();
                }
            });
        })
        .detach();
    }

    #[must_use]
    pub fn open_workspace_count(&self) -> usize {
        self.workspace_states.len() + usize::from(self.active_workspace.is_some())
    }

    #[must_use]
    pub fn all_terminal_views(&self, cx: &App) -> Vec<Entity<TerminalView>> {
        let mut out = Vec::new();
        for split in self.terminal_views.values() {
            out.extend(split.read(cx).all_views());
        }
        for state in self.workspace_states.values() {
            for split in state.terminal_views.values() {
                out.extend(split.read(cx).all_views());
            }
        }
        out
    }

    #[must_use]
    pub fn missing_folder_error(&self) -> Option<&SharedString> {
        self.active_missing_error.as_ref()
    }

    pub(crate) fn render_missing_folder_card(
        &self,
        title: SharedString,
        message: SharedString,
        is_focused: bool,
        theme: &OrcaTheme,
    ) -> AnyElement {
        PaneCard::new(title)
            .subtitle("Directory unavailable")
            .leading_icon(LucideIcon::AlertTriangle)
            .focused(is_focused)
            .flush_edges(true)
            .polarity(PaneSurfacePolarity::FollowApp)
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(6.0))
                    .p(px(16.0))
                    .child(
                        div()
                            .text_size(px(theme.styleguide.subtext_font_px))
                            .text_color(theme.destructive())
                            .child(message),
                    )
                    .child(
                        div()
                            .text_size(px(theme.fonts().xs2.px))
                            .text_color(theme.muted_foreground())
                            .child(
                                "Restore the directory or remove this workspace from the sidebar.",
                            ),
                    ),
            )
            .build(theme)
    }

    pub(crate) fn render_new_tab_menu(
        &self,
        group_id: GroupId,
        theme: &OrcaTheme,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let is_ssh = self
            .active_workspace_record
            .as_ref()
            .is_some_and(|w| w.host_kind == HostKind::Ssh);
        let installed = self.new_tab_agents.as_deref();

        let hover_bg = theme.accent();
        let mut rows: Vec<AnyElement> = Vec::new();
        let new_term_el = div()
            .id("new-tab-terminal")
            .relative()
            .flex()
            .h(px(28.0))
            .items_center()
            .gap(px(8.0))
            .px(px(8.0))
            .rounded(px(theme.radii().sm))
            .text_size(px(theme.styleguide.subtext_font_px))
            .text_color(theme.foreground())
            .cursor_pointer()
            .hover(move |s| s.bg(hover_bg))
            .on_click(cx.listener(move |this, _, window, cx| {
                this.new_tab_menu_group = None;
                if let Some(cb) = this.on_new_terminal.clone() {
                    cb(group_id, window, cx);
                } else {
                    let ws_id = this
                        .active_workspace
                        .clone()
                        .unwrap_or_else(|| "local".into());
                    let id = this.layout.add_tab(
                        group_id,
                        ws_id.clone(),
                        "Terminal".into(),
                        WorkbenchTabKind::Terminal,
                    );
                    let cwd = this
                        .active_workspace_path
                        .clone()
                        .filter(|p| p.is_dir())
                        .unwrap_or_else(default_shell_dir);
                    let split = make_split_for_dir(
                        cwd,
                        ws_id,
                        id,
                        this.on_terminal_session.clone(),
                        None,
                        true,
                        cx,
                    );
                    this.terminal_views.insert(id, split);
                    this.sync_terminal_visibility(cx);
                    this.focus_active_terminal(window, cx);
                    cx.notify();
                }
            }))
            .child(icon(
                LucideIcon::Terminal,
                px(13.0),
                theme.muted_foreground(),
            ))
            .child("New Terminal");
        #[cfg(feature = "gate")]
        let new_term_el = new_term_el.child(crate::gate_bounds::probe("new-tab-terminal"));
        rows.push(new_term_el.into_any_element());
        if !is_ssh {
            let chat = div()
                .id("new-tab-chat")
                .relative()
                .flex()
                .h(px(28.0))
                .items_center()
                .gap(px(8.0))
                .px(px(8.0))
                .rounded(px(theme.radii().sm))
                .text_size(px(theme.styleguide.subtext_font_px))
                .text_color(theme.foreground())
                .cursor_pointer()
                .hover(move |s| s.bg(hover_bg))
                .on_click(cx.listener(move |this, _, window, cx| {
                    this.open_chat_tab(group_id, window, cx);
                }))
                .child(icon(
                    LucideIcon::Sparkles,
                    px(13.0),
                    theme.muted_foreground(),
                ))
                .child("New Chat");
            #[cfg(feature = "gate")]
            let chat = chat.child(crate::gate_bounds::probe("new-tab-chat"));
            rows.push(chat.into_any_element());
        }

        if !is_ssh {
            rows.push(
                div()
                    .my(px(4.0))
                    .h(px(1.0))
                    .w_full()
                    .bg(theme.border())
                    .into_any_element(),
            );
            rows.push(
                div()
                    .px(px(8.0))
                    .py(px(2.0))
                    .text_size(px(theme.fonts().xs2.px))
                    .text_color(theme.muted_foreground())
                    .child("Launch Agent")
                    .into_any_element(),
            );
            match installed {
                None => {
                    rows.push(
                        div()
                            .px(px(8.0))
                            .py(px(4.0))
                            .text_size(px(theme.fonts().xs2.px))
                            .text_color(theme.muted_foreground())
                            .child("Checking installed agents…")
                            .into_any_element(),
                    );
                }
                Some([]) => {
                    rows.push(
                        div()
                            .px(px(8.0))
                            .py(px(4.0))
                            .text_size(px(theme.fonts().xs2.px))
                            .text_color(theme.muted_foreground())
                            .child("No agents found on PATH")
                            .into_any_element(),
                    );
                }
                Some(list) => {
                    for agent in list {
                        let probe_id = format!("new-tab-agent-{}", agent.spec.id);
                        let display = agent.spec.display_name;
                        let agent_clone = agent.clone();
                        let item = div()
                            .id(SharedString::from(probe_id.clone()))
                            .relative()
                            .flex()
                            .h(px(28.0))
                            .items_center()
                            .gap(px(8.0))
                            .px(px(8.0))
                            .rounded(px(theme.radii().sm))
                            .text_size(px(theme.styleguide.subtext_font_px))
                            .text_color(theme.foreground())
                            .cursor_pointer()
                            .hover(move |s| s.bg(hover_bg))
                            .on_click(cx.listener(move |this, _, window, cx| {
                                this.open_agent_tab(group_id, agent_clone.clone(), window, cx);
                            }))
                            .child(icon(
                                LucideIcon::Sparkles,
                                px(13.0),
                                theme.muted_foreground(),
                            ))
                            .child(display);
                        #[cfg(feature = "gate")]
                        let item = item.child(crate::gate_bounds::probe(probe_id));
                        rows.push(item.into_any_element());
                    }
                }
            }
        }

        div()
            .absolute()
            .right(px(36.0))
            .top(px(theme.spacing().split_tab_strip_height + 4.0))
            .w(px(220.0))
            .rounded(px(theme.radii().md))
            .border_1()
            .border_color(theme.border())
            .bg(theme.popover())
            .p(px(4.0))
            .flex()
            .flex_col()
            .shadow_md()
            .children(rows)
            .into_any_element()
    }
}

pub(crate) fn render_drop_overlay(zone: TabDropZone, theme: &OrcaTheme) -> AnyElement {
    let overlay_bg = theme.ring().opacity(0.14);
    let overlay_border = theme.ring().opacity(0.55);
    let mut overlay = div()
        .absolute()
        .bg(overlay_bg)
        .border_1()
        .border_color(overlay_border)
        .rounded(px(theme.radii().sm));
    overlay = match zone {
        TabDropZone::Center => overlay.inset_2(),
        TabDropZone::Left => overlay.left_0().top_0().bottom_0().w(gpui::relative(0.5)),
        TabDropZone::Right => overlay.right_0().top_0().bottom_0().w(gpui::relative(0.5)),
        TabDropZone::Up => overlay.left_0().right_0().top_0().h(gpui::relative(0.5)),
        TabDropZone::Down => overlay.left_0().right_0().bottom_0().h(gpui::relative(0.5)),
    };
    overlay.into_any_element()
}

fn has_any_child_process(pids: &[u32]) -> bool {
    if pids.is_empty() {
        return false;
    }
    let mut system = sysinfo::System::new();
    system.refresh_processes_specifics(
        sysinfo::ProcessesToUpdate::All,
        sysinfo::ProcessRefreshKind::new(),
    );
    let targets: Vec<sysinfo::Pid> = pids.iter().copied().map(sysinfo::Pid::from_u32).collect();
    system
        .processes()
        .values()
        .any(|proc_info| proc_info.parent().is_some_and(|p| targets.contains(&p)))
}
