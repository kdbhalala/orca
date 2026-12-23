//! The app's one agent-hook listener and each terminal's place in it.

use std::cell::RefCell;
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, OnceLock, PoisonError};

use orca_agents::hooks::{HookListener, HookPaneRegistration};
use orca_pty::PtyOptions;

use super::{StatusCell, TerminalSession, now_unix_ms};

static LISTENER: OnceLock<HookListener> = OnceLock::new();

thread_local! {
    /// The workspace whose terminal is being spawned on this thread.
    static WORKSPACE: RefCell<Option<String>> = const { RefCell::new(None) };
}

/// Names the workspace of any terminal spawned inside `spawn`.
pub fn in_workspace<T>(id: &str, spawn: impl FnOnce() -> T) -> T {
    let previous = WORKSPACE.replace(Some(id.to_owned()));
    let out = spawn();
    WORKSPACE.set(previous);
    out
}

pub(super) fn start(data_dir: &Path, runtime: &tokio::runtime::Handle) {
    let _guard = runtime.enter();
    match HookListener::start(data_dir) {
        Ok(listener) => {
            let _ = LISTENER.set(listener);
        }
        Err(e) => tracing::warn!("agent hooks are unavailable: {e}"),
    }
}

struct Target {
    status: Arc<Mutex<StatusCell>>,
    exited: Arc<AtomicBool>,
}

#[derive(Clone)]
pub(super) struct PaneHooks {
    registration: Arc<Mutex<HookPaneRegistration>>,
    target: Arc<OnceLock<Target>>,
}

impl PaneHooks {
    /// Points this terminal's events at `session`'s status record.
    pub(super) fn bind(&self, session: &mut TerminalSession) {
        let _ = self.target.set(Target {
            status: Arc::clone(&session.status),
            exited: Arc::clone(&session.exited),
        });
        session.hooks = Some(self.clone());
    }

    pub(super) fn rebind(&self, key: &str) {
        self.registration
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .rebind(key);
    }
}

/// Gives a new local shell its own hook identity, never one inherited from a parent Orca.
pub(super) fn prepare(opts: &mut PtyOptions) -> Option<PaneHooks> {
    opts.env.retain(|key, _| {
        !key.starts_with("ORCA_AGENT_HOOK_")
            && !matches!(
                key.as_str(),
                "ORCA_PANE_KEY"
                    | "ORCA_TAB_ID"
                    | "ORCA_AGENT_PANE"
                    | "ORCA_AGENT_LAUNCH"
                    | "ORCA_AGENT_LAUNCH_TOKEN"
            )
    });
    let listener = LISTENER.get()?;
    let target: Arc<OnceLock<Target>> = Arc::default();
    let bound = Arc::clone(&target);
    let registration = listener.register(move |event| {
        let Some(target) = bound.get() else { return };
        if target.exited.load(Ordering::Acquire) {
            return;
        }
        let Ok(mut cell) = target.status.lock() else {
            return;
        };
        let update = cell.machine.handle_hook_event(&event, now_unix_ms());
        let sink = (!update.is_noop()).then(|| cell.sink.clone()).flatten();
        drop(cell);
        if let Some(sink) = sink {
            sink(update);
        }
    });
    let key = registration.key().to_owned();
    for (name, value) in listener.pty_env() {
        opts.env.insert(name.to_owned(), value);
    }
    // The alias survives agents that scrub KEY-named variables from their tools.
    opts.env.insert("ORCA_AGENT_PANE".to_owned(), key.clone());
    if let Some((tab, _)) = key.split_once(':') {
        opts.env.insert("ORCA_TAB_ID".to_owned(), tab.to_owned());
    }
    opts.env.insert("ORCA_PANE_KEY".to_owned(), key);
    if let Some(workspace) = WORKSPACE.with_borrow(Clone::clone) {
        opts.env.insert("ORCA_WORKTREE_ID".to_owned(), workspace);
    }
    Some(PaneHooks {
        registration: Arc::new(Mutex::new(registration)),
        target,
    })
}

impl TerminalSession {
    /// Removes the endpoint file so no script posts to a closed listener.
    pub fn stop_hooks() {
        if let Some(listener) = LISTENER.get() {
            listener.remove_endpoint();
        }
    }
}
