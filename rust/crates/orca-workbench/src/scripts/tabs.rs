//! The terminal tabs a new workspace starts with.

use std::collections::HashMap;
use std::path::{Path, PathBuf};

use gpui::{App, Context, Entity, Focusable as _, SharedString, Window};
use orca_terminal_view::{SplitTerminalView, TerminalSession};

use super::create::{Launch, TabSpec};
use crate::data_source::WorkspaceRecord;
use crate::tab_bar::TabGroupTreeView;
use crate::tab_groups::{TabGroupLayout, TabId, WorkbenchTabKind};
use crate::tab_spawn::make_split_for_dir;

type Views = HashMap<TabId, Entity<SplitTerminalView>>;

impl TabGroupTreeView {
    /// Opens the default tabs and the Setup tab in the workspace that was just created, also when
    /// the user has moved to another one. `false` when that workspace has no tabs to add to.
    #[must_use]
    pub(crate) fn open_launch(
        &mut self,
        record: &WorkspaceRecord,
        launch: &Launch,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        if launch.tabs.is_empty() && launch.setup.is_none() {
            return true;
        }
        let Some(cwd) = record.path.as_deref().map(PathBuf::from) else {
            return false;
        };
        let ws_id: SharedString = record.id.clone();
        if self.active_workspace.as_ref() == Some(&ws_id) {
            let mut layout =
                std::mem::replace(&mut self.layout, TabGroupLayout::single(Vec::new()));
            let mut views = std::mem::take(&mut self.terminal_views);
            let first = self.add_launch(&mut layout, &mut views, &ws_id, &cwd, launch, cx);
            self.layout = layout;
            self.terminal_views = views;
            if first && let Some(view) = self.active_terminal_view(cx) {
                let handle = view.read(cx).focus_handle(cx);
                window.focus(&handle, cx);
            }
        } else {
            let Some(mut state) = self.workspace_states.remove(&ws_id) else {
                return false;
            };
            let added = self.add_launch(
                &mut state.layout,
                &mut state.terminal_views,
                &ws_id,
                &cwd,
                launch,
                cx,
            );
            self.workspace_states.insert(ws_id, state);
            if !added {
                return false;
            }
        }
        self.sync_terminal_visibility(cx);
        cx.notify();
        true
    }

    fn add_launch(
        &self,
        layout: &mut TabGroupLayout,
        views: &mut Views,
        ws_id: &SharedString,
        cwd: &Path,
        launch: &Launch,
        cx: &mut Context<Self>,
    ) -> bool {
        let group = layout.focused_group_id;
        let Some(first) = layout.groups.get(&group).and_then(|g| g.active_tab_id) else {
            return false;
        };
        for (index, TabSpec { title, command }) in launch.tabs.iter().enumerate() {
            let tab_id = if index == 0 {
                first
            } else {
                let tab_id = layout.add_tab(
                    group,
                    ws_id.clone(),
                    "Terminal".into(),
                    WorkbenchTabKind::Terminal,
                );
                views.insert(tab_id, self.shell_split(tab_id, ws_id, cwd, None, cx));
                tab_id
            };
            if let Some(title) = title {
                set_title(layout, tab_id, title.clone().into());
            }
            if let Some(command) = command {
                type_into(views, tab_id, command, cx);
            }
        }
        if let Some(setup) = &launch.setup {
            let tab_id = layout.add_tab(
                group,
                ws_id.clone(),
                "Setup".into(),
                WorkbenchTabKind::Terminal,
            );
            let session = orca_terminal_view::in_workspace(ws_id, || {
                TerminalSession::spawn_shell_with_env(
                    cwd,
                    &setup.env,
                    orca_terminal_view::scrollback(),
                )
            })
            .unwrap_or_else(|e| {
                let session = TerminalSession::headless(120, 36, orca_terminal_view::scrollback());
                session.feed_bytes(format!("Failed to start the setup shell: {e}\r\n").as_bytes());
                session
            });
            views.insert(
                tab_id,
                self.shell_split(tab_id, ws_id, cwd, Some(session), cx),
            );
            type_into(views, tab_id, &setup.line, cx);
        }
        // Setup runs beside the first tab, which keeps the focus.
        if let Some(state) = layout.groups.get_mut(&group) {
            state.activate(first);
        }
        true
    }

    fn shell_split(
        &self,
        tab_id: TabId,
        workspace: &SharedString,
        cwd: &Path,
        session: Option<TerminalSession>,
        cx: &mut Context<Self>,
    ) -> Entity<SplitTerminalView> {
        make_split_for_dir(
            cwd.to_path_buf(),
            workspace.clone(),
            tab_id,
            self.on_terminal_session.clone(),
            session.map(|s| (cwd.to_path_buf(), s)),
            true,
            cx,
        )
    }
}

fn set_title(layout: &mut TabGroupLayout, tab_id: TabId, title: SharedString) {
    for group in layout.groups.values_mut() {
        for tab in group.tabs.iter_mut().filter(|t| t.id == tab_id) {
            tab.title = title.clone();
        }
    }
}

fn type_into(views: &Views, tab_id: TabId, line: &str, cx: &App) {
    if let Some(view) = views
        .get(&tab_id)
        .and_then(|split| split.read(cx).active_view())
    {
        view.read(cx)
            .session()
            .write_bytes(format!("{line}\r").into_bytes());
    }
}

#[cfg(feature = "gate")]
impl crate::WorkbenchShell {
    /// `(title, visible text)` of a workspace's terminal tabs, in tab order, shown or not.
    #[must_use]
    pub fn gate_tab_texts(&self, workspace: &str, cx: &gpui::App) -> Vec<(String, String)> {
        let tabs = self.tab_groups.read(cx);
        let (layout, views) = match tabs.workspace_states.get(workspace) {
            Some(state) => (&state.layout, &state.terminal_views),
            None => (&tabs.layout, &tabs.terminal_views),
        };
        let Some(group) = layout.groups.get(&layout.focused_group_id) else {
            return Vec::new();
        };
        group
            .tabs
            .iter()
            .filter(|t| t.workspace_id.as_ref() == workspace)
            .filter_map(|t| {
                let view = views.get(&t.id)?.read(cx).active_view()?;
                Some((t.title.to_string(), view.read(cx).session().visible_text()))
            })
            .collect()
    }
}
