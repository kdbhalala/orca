//! Chat tabs in the tab-group host: open, restore, focus, close and status.

use super::{ChatView, ChatViewEvent};
use crate::HostKind;
use crate::tab_bar::TabGroupTreeView;
use crate::tab_groups::{GroupId, TabId, WorkbenchTabKind};
use crate::tab_spawn::default_shell_dir;
use gpui::{AnyView, App, AppContext as _, Context, Entity, SharedString, Window};
use orca_terminal_view::StatusSink;
use std::{collections::HashMap, path::PathBuf, rc::Rc};

/// Where a chat in (workspace, tab) reports that it works or waits.
pub type OnChatStatus = Rc<dyn Fn(SharedString, TabId) -> StatusSink>;

impl TabGroupTreeView {
    pub fn set_on_chat_status(&mut self, callback: OnChatStatus) {
        self.on_chat_status = Some(callback);
    }

    /// A new chat tab in the current workspace, showing `session` if one is stored.
    pub fn open_chat_tab(
        &mut self,
        group_id: GroupId,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.new_tab_menu_group = None;
        if !self.chat_allowed() {
            return;
        }
        let workspace: SharedString = self
            .active_workspace
            .clone()
            .unwrap_or_else(|| "local".into());
        let tab_id = self.layout.add_tab(
            group_id,
            workspace.clone(),
            "Chat".into(),
            WorkbenchTabKind::Chat,
        );
        if let Some(group) = self.layout.groups.get_mut(&group_id) {
            group.activate(tab_id);
        }
        let chat = self.attach_chat(tab_id, workspace, None, cx);
        self.sync_terminal_visibility(cx);
        let composer = chat.read(cx).composer.read(cx).focus_handle().clone();
        window.focus(&composer, cx);
        self.save_layout(cx, false);
        cx.notify();
    }

    /// Chats run through the local orcad only.
    pub(crate) fn chat_allowed(&self) -> bool {
        !self
            .active_workspace_record
            .as_ref()
            .is_some_and(|w| w.host_kind == HostKind::Ssh)
    }

    /// New chat from a shortcut or the palette, in the focused group.
    pub fn open_chat_here(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.open_chat_tab(self.layout.focused_group_id, window, cx);
    }

    pub(crate) fn attach_chat(
        &mut self,
        tab_id: TabId,
        workspace: SharedString,
        session: Option<String>,
        cx: &mut Context<Self>,
    ) -> Entity<ChatView> {
        let cwd = self
            .active_workspace_path
            .clone()
            .filter(|p| p.is_dir())
            .unwrap_or_else(default_shell_dir);
        let sink = self
            .on_chat_status
            .as_ref()
            .map(|make| make(workspace.clone(), tab_id));
        let id = workspace.to_string();
        let chat = cx.new(|cx| ChatView::new(session, id, cwd, sink, cx));
        cx.observe(&chat, move |this, chat, cx| {
            let title: SharedString = chat.read(cx).title().into();
            let layouts = std::iter::once(&mut this.layout).chain(
                this.workspace_states
                    .get_mut(&workspace)
                    .map(|s| &mut s.layout),
            );
            for tab in layouts
                .flat_map(|l| l.groups.values_mut())
                .flat_map(|g| &mut g.tabs)
                .filter(|t| t.id == tab_id && t.workspace_id == workspace)
            {
                if tab.title != title && title != "Chat" {
                    tab.title = title.clone();
                    cx.notify();
                }
            }
        })
        .detach();
        let root: Option<SharedString> = self
            .active_workspace_path
            .as_ref()
            .map(|p| p.display().to_string().into());
        let opener = self
            .active_workspace
            .clone()
            .unwrap_or_else(|| "local".into());
        cx.subscribe(&chat, move |this, _, event, cx| match event {
            ChatViewEvent::OpenFile(path) => {
                // The same containment rule as a link in a Markdown preview.
                if root
                    .as_deref()
                    .is_some_and(|r| crate::editor::resolves_inside(r, path))
                {
                    this.open_file(PathBuf::from(path), opener.clone(), root.clone(), None, cx);
                }
            }
            ChatViewEvent::Changed => this.save_layout(cx, false),
        })
        .detach();
        self.attach_tab_view(tab_id, chat.clone().into());
        chat
    }

    pub(crate) fn chat(&self, tab_id: TabId) -> Option<Entity<ChatView>> {
        self.custom_views.get(&tab_id)?.clone().downcast().ok()
    }

    /// Whether a tab of any workspace shows the stored chat `session`.
    pub(crate) fn chat_shown(&self, session: &str, cx: &App) -> bool {
        std::iter::once(&self.custom_views)
            .chain(self.workspace_states.values().map(|s| &s.custom_views))
            .flat_map(|views| views.values())
            .filter_map(|view| view.clone().downcast::<ChatView>().ok())
            .any(|chat| chat.read(cx).session.as_deref() == Some(session))
    }

    /// Stops a chat whose view left the tabs, unless another tab shows it.
    pub(crate) fn close_chat(&self, chat: &Entity<ChatView>, cx: &mut App) {
        let shared = chat
            .read(cx)
            .session
            .as_deref()
            .is_some_and(|s| self.chat_shown(s, cx));
        chat.update(cx, |chat, _| {
            if shared {
                chat.clear_status();
            } else {
                chat.close();
            }
        });
    }

    /// Stops the chats of a removed workspace.
    pub(crate) fn close_chats(&self, views: HashMap<TabId, AnyView>, cx: &mut App) {
        for chat in views.into_values().filter_map(|v| v.downcast().ok()) {
            self.close_chat(&chat, cx);
        }
    }

    /// The chat shown in the focused group.
    #[must_use]
    pub fn active_chat(&self) -> Option<Entity<ChatView>> {
        let group = self.layout.groups.get(&self.layout.focused_group_id)?;
        self.custom_views
            .get(&group.active_tab_id?)?
            .clone()
            .downcast()
            .ok()
    }

    pub(crate) fn focus_active_chat(&self, window: &mut Window, cx: &mut App) {
        if let Some(chat) = self.active_chat() {
            let composer = chat.read(cx).composer.read(cx).focus_handle().clone();
            window.focus(&composer, cx);
        }
    }
}
