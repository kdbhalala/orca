//! The terminal tabs a new workspace starts with.

use std::path::PathBuf;

use gpui::{Context, Focusable as _, SharedString, Window};
use orca_terminal_view::TerminalSession;

use super::create::{Launch, TabSpec};
use crate::tab_bar::TabGroupTreeView;
use crate::tab_groups::{TabId, WorkbenchTabKind};
use crate::tab_spawn::make_split_for_dir;

impl TabGroupTreeView {
    fn set_title(&mut self, tab_id: TabId, title: SharedString) {
        for group in self.layout.groups.values_mut() {
            for tab in group.tabs.iter_mut().filter(|t| t.id == tab_id) {
                tab.title = title.clone();
            }
        }
    }

    fn type_into(&self, tab_id: TabId, line: &str, cx: &Context<Self>) {
        if let Some(view) = self
            .terminal_views
            .get(&tab_id)
            .and_then(|split| split.read(cx).active_view())
        {
            view.read(cx)
                .session()
                .write_bytes(format!("{line}\r").into_bytes());
        }
    }

    /// Opens the default tabs and the Setup tab in the workspace that was just created.
    pub(crate) fn open_launch(
        &mut self,
        workspace: &str,
        launch: &Launch,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let idle = launch.tabs.is_empty() && launch.setup.is_none();
        if idle || self.active_workspace.as_deref() != Some(workspace) {
            return;
        }
        let (Some(ws_id), Some(cwd)) = (
            self.active_workspace.clone(),
            self.active_workspace_path.clone(),
        ) else {
            return;
        };
        let group = self.layout.focused_group_id;
        let Some(first) = self.layout.groups.get(&group).and_then(|g| g.active_tab_id) else {
            return;
        };
        for (index, TabSpec { title, command }) in launch.tabs.iter().enumerate() {
            let tab_id = if index == 0 {
                first
            } else {
                let tab_id = self.layout.add_tab(
                    group,
                    ws_id.clone(),
                    "Terminal".into(),
                    WorkbenchTabKind::Terminal,
                );
                self.open_shell(tab_id, ws_id.clone(), cwd.clone(), None, cx);
                tab_id
            };
            if let Some(title) = title {
                self.set_title(tab_id, title.clone().into());
            }
            if let Some(command) = command {
                self.type_into(tab_id, command, cx);
            }
        }
        if let Some(setup) = &launch.setup {
            let tab_id = self.layout.add_tab(
                group,
                ws_id.clone(),
                "Setup".into(),
                WorkbenchTabKind::Terminal,
            );
            let session = orca_terminal_view::in_workspace(&ws_id, || {
                TerminalSession::spawn_shell_with_env(
                    &cwd,
                    &setup.env,
                    orca_terminal_view::scrollback(),
                )
            })
            .unwrap_or_else(|e| {
                let session = TerminalSession::headless(120, 36, orca_terminal_view::scrollback());
                session.feed_bytes(format!("Failed to start the setup shell: {e}\r\n").as_bytes());
                session
            });
            self.open_shell(tab_id, ws_id.clone(), cwd.clone(), Some(session), cx);
            self.type_into(tab_id, &setup.line, cx);
        }
        // Setup runs beside the first tab, which keeps the focus.
        if let Some(state) = self.layout.groups.get_mut(&group) {
            state.activate(first);
        }
        if let Some(view) = self.active_terminal_view(cx) {
            let handle = view.read(cx).focus_handle(cx);
            window.focus(&handle, cx);
        }
        self.sync_terminal_visibility(cx);
        cx.notify();
    }

    fn open_shell(
        &mut self,
        tab_id: TabId,
        workspace: SharedString,
        cwd: PathBuf,
        session: Option<TerminalSession>,
        cx: &mut Context<Self>,
    ) {
        let initial = session.map(|s| (cwd.clone(), s));
        let split = make_split_for_dir(
            cwd,
            workspace,
            tab_id,
            self.on_terminal_session.clone(),
            initial,
            true,
            cx,
        );
        self.terminal_views.insert(tab_id, split);
    }
}

#[cfg(feature = "gate")]
impl crate::WorkbenchShell {
    /// `(title, visible text)` of the active workspace's terminal tabs, in tab order.
    #[must_use]
    pub fn gate_tab_texts(&self, cx: &gpui::App) -> Vec<(String, String)> {
        let tabs = self.tab_groups.read(cx);
        let Some(group) = tabs.layout.groups.get(&tabs.layout.focused_group_id) else {
            return Vec::new();
        };
        group
            .tabs
            .iter()
            .filter(|t| Some(t.workspace_id.as_ref()) == tabs.active_workspace.as_deref())
            .filter_map(|t| {
                let view = tabs.terminal_views.get(&t.id)?.read(cx).active_view()?;
                Some((t.title.to_string(), view.read(cx).session().visible_text()))
            })
            .collect()
    }
}
