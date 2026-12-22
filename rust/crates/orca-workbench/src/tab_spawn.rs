//! Local shell spawning for workspace terminal tabs.

use std::path::{Path, PathBuf};

use gpui::{AppContext as _, Context, Entity, SharedString};
use orca_terminal_view::{DEFAULT_SCROLLBACK, SplitTerminalView, TerminalSession, TerminalView};

use crate::tab_bar::TabGroupTreeView;
use crate::tab_groups::TabId;
use crate::tab_hooks::OnTerminalSession;

pub(crate) fn default_shell_dir() -> PathBuf {
    std::env::var_os(if cfg!(windows) { "USERPROFILE" } else { "HOME" })
        .map(PathBuf::from)
        .filter(|p| p.is_dir() && p.parent().is_some())
        .unwrap_or_else(std::env::temp_dir)
}

pub(crate) fn spawn_shell_or_error(cwd: &Path) -> TerminalSession {
    if !cwd.is_dir() {
        let fallback = TerminalSession::headless(120, 36, DEFAULT_SCROLLBACK);
        fallback.feed_bytes(format!("Folder not found: {}\r\n", cwd.display()).as_bytes());
        return fallback;
    }
    match TerminalSession::spawn_shell_in_dir(cwd, 120, 36, DEFAULT_SCROLLBACK) {
        Ok(session) => session,
        Err(err) => {
            let fallback = TerminalSession::headless(120, 36, DEFAULT_SCROLLBACK);
            fallback.feed_bytes(format!("Failed to start local shell: {err}\r\n").as_bytes());
            fallback
        }
    }
}

pub(crate) fn make_split_for_dir(
    cwd: PathBuf,
    ws_id: SharedString,
    tab_id: TabId,
    on_session: Option<OnTerminalSession>,
    cx: &mut Context<TabGroupTreeView>,
) -> Entity<SplitTerminalView> {
    let session = spawn_shell_or_error(&cwd);
    if let Some(cb) = &on_session {
        cb(&session, ws_id.clone(), tab_id, 1);
    }
    let term = cx.new(|cx| TerminalView::new(session, cx));
    cx.new(|cx| {
        SplitTerminalView::new(term, cx).with_session_factory(move |pane_id| {
            let s = spawn_shell_or_error(&cwd);
            if let Some(cb) = &on_session {
                cb(&s, ws_id.clone(), tab_id, pane_id);
            }
            s
        })
    })
}
