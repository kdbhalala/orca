//! Hooks the workbench shell registers on the tab tree, and the tab activity mark it drives.

use gpui::{App, SharedString, Window};
use orca_terminal_view::TerminalSession;

use crate::tab_bar::TabGroupTreeView;
use crate::tab_groups::{GroupId, TabId};
use crate::workspace_tabs::PendingCloseTab;

pub type OnRequestCloseTab = std::rc::Rc<dyn Fn(PendingCloseTab, &mut App)>;
pub type OnNewTerminal = std::rc::Rc<dyn Fn(GroupId, &mut Window, &mut App)>;
pub type OnTerminalSession =
    std::rc::Rc<dyn Fn(&TerminalSession, SharedString, TabId, orca_terminal_view::PaneId)>;
pub type OnWorkspaceRemoved = std::rc::Rc<dyn Fn(SharedString, &mut App)>;
pub type OnSurfaceChanged = std::rc::Rc<dyn Fn(&mut App)>;

impl TabGroupTreeView {
    pub fn set_on_request_close_tab(&mut self, cb: OnRequestCloseTab) {
        self.on_request_close_tab = Some(cb);
    }

    pub fn set_on_new_terminal(&mut self, cb: OnNewTerminal) {
        self.on_new_terminal = Some(cb);
    }

    pub fn set_on_terminal_session(&mut self, cb: OnTerminalSession) {
        self.on_terminal_session = Some(cb);
    }

    pub fn set_on_workspace_removed(&mut self, cb: OnWorkspaceRemoved) {
        self.on_workspace_removed = Some(cb);
    }

    pub fn set_on_surface_changed(&mut self, cb: OnSurfaceChanged) {
        self.on_surface_changed = Some(cb);
    }

    /// Updates `has_activity` for a tab in either the active or a hidden workspace.
    /// Returns `true` only when the flag actually changed.
    pub fn set_tab_activity(&mut self, workspace_id: &str, tab_id: TabId, active: bool) -> bool {
        let layout = if self.active_workspace.as_deref() == Some(workspace_id) {
            &mut self.layout
        } else if let Some(state) = self.workspace_states.get_mut(workspace_id) {
            &mut state.layout
        } else {
            return false;
        };
        for group in layout.groups.values_mut() {
            if let Some(tab) = group.tabs.iter_mut().find(|t| t.id == tab_id) {
                if tab.has_activity == active {
                    return false;
                }
                tab.has_activity = active;
                return true;
            }
        }
        false
    }
}
