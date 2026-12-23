//! Local shell spawning for workspace terminal tabs.

use std::path::{Path, PathBuf};

use gpui::{AppContext as _, Context, Entity, SharedString};
use orca_terminal_view::{SplitTerminalView, TerminalSession, TerminalView};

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
        let fallback = TerminalSession::headless(120, 36, orca_terminal_view::scrollback());
        fallback.feed_bytes(format!("Folder not found: {}\r\n", cwd.display()).as_bytes());
        return fallback;
    }
    match TerminalSession::spawn_shell_in_dir(cwd, 120, 36, orca_terminal_view::scrollback()) {
        Ok(session) => session,
        Err(err) => {
            let fallback = TerminalSession::headless(120, 36, orca_terminal_view::scrollback());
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
    initial: Option<(PathBuf, TerminalSession)>,
    local: bool,
    cx: &mut Context<TabGroupTreeView>,
) -> Entity<SplitTerminalView> {
    let workspace = ws_id.clone();
    let spawn = move |path: &Path| {
        if local {
            orca_terminal_view::in_workspace(&workspace, || spawn_shell_or_error(path))
        } else {
            TerminalSession::in_process_shell(path, orca_terminal_view::scrollback())
                .unwrap_or_else(|_| {
                    TerminalSession::headless(120, 36, orca_terminal_view::scrollback())
                })
        }
    };
    let session = match initial {
        Some((path, s)) if path == cwd && local => s,
        Some((_, s)) => {
            s.terminate_async(false);
            spawn(&cwd)
        }
        None => spawn(&cwd),
    };
    if let Some(cb) = &on_session {
        cb(&session, ws_id.clone(), tab_id, 1);
    }
    let term = cx.new(|cx| TerminalView::new(session, cx));
    cx.new(|cx| {
        SplitTerminalView::new(term, cx).with_session_factory(move |pane_id| {
            let s = spawn(&cwd);
            if let Some(cb) = &on_session {
                cb(&s, ws_id.clone(), tab_id, pane_id);
            }
            s
        })
    })
}

pub struct Startup {
    pub source: crate::OrcaStateDataSource,
    first: Option<(PathBuf, TerminalSession)>,
    /// Stored settings and why they could not be read, for the first frame.
    pub settings: (serde_json::Map<String, serde_json::Value>, Option<String>),
}
impl Startup {
    pub fn prepare() -> Self {
        let source = crate::catalog::load().unwrap_or_else(|e| {
            eprintln!("Workspace catalog unavailable: {e}");
            crate::OrcaStateDataSource::from_catalog(&Default::default())
        });
        let settings = TerminalSession::daemon_root()
            .map(crate::settings::sync::read)
            .unwrap_or_default();
        // The first shell keeps the history length it starts with.
        let rows =
            crate::settings::model::Values(settings.0.clone()).number("terminalScrollbackRows");
        orca_terminal_view::set_scrollback(rows as usize);
        let first = TerminalSession::daemon_root().and_then(|root| {
            if root.join("terminal-layout.json").exists() {
                return None;
            }
            let workspace = source.snapshot().workspaces.first().map(|w| w.id.clone());
            let cwd = match source.snapshot().workspaces.first() {
                Some(ws) if ws.host_kind == crate::HostKind::Local => {
                    PathBuf::from(ws.path.as_deref()?)
                }
                None => default_shell_dir(),
                _ => return None,
            };
            if !cwd.is_dir() {
                return None;
            }
            let session = match &workspace {
                Some(id) => orca_terminal_view::in_workspace(id, || spawn_shell_or_error(&cwd)),
                None => spawn_shell_or_error(&cwd),
            };
            Some((cwd, session))
        });
        Self {
            source,
            first,
            settings,
        }
    }
}
impl Drop for Startup {
    fn drop(&mut self) {
        if let Some((_, session)) = self.first.take() {
            session.terminate_async(false)
        }
    }
}
impl TabGroupTreeView {
    pub fn take_startup(&mut self, startup: &mut Startup) {
        self.initial_shell = startup.first.take();
    }
}
