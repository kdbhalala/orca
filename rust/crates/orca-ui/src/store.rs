//! Fine-grained reactive UI state replacing Zustand subscriptions.
//!
//! Each workspace, tab, and pane lives in its own GPUI `Entity` so updating one item
//! notifies only observers subscribed to that item's ID.

use std::collections::HashMap;

use gpui::{App, AppContext as _, BorrowAppContext as _, Entity, Global, SharedString};
use orca_theme::ThemeScheme;

use crate::theme::OrcaTheme;

/// Distinguishes git worktree workspaces from plain folder workspaces.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum WorkspaceKind {
    GitWorktree,
    Folder,
}

/// Execution host badge shown for a workspace.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum WorkspaceHostKind {
    Local,
    Ssh,
    Wsl,
}

impl WorkspaceHostKind {
    #[must_use]
    pub const fn label(self) -> &'static str {
        match self {
            Self::Local => "Local",
            Self::Ssh => "SSH",
            Self::Wsl => "WSL",
        }
    }
}

/// Per-workspace reactive record.
#[derive(Clone, Debug)]
pub struct WorkspaceItem {
    pub id: SharedString,
    pub project: SharedString,
    pub name: SharedString,
    pub path: SharedString,
    pub kind: WorkspaceKind,
    pub branch: Option<SharedString>,
    pub host: WorkspaceHostKind,
    pub unread_count: usize,
    pub agent_working: bool,
}

/// Per-tab reactive record.
#[derive(Clone, Debug)]
pub struct TabItem {
    pub id: SharedString,
    pub workspace_id: SharedString,
    pub title: SharedString,
    pub pane_id: SharedString,
    pub dirty: bool,
}

/// Pane content type shown inside a `PaneCard`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum PaneKind {
    Terminal,
    Editor,
    Chat,
    Browser,
}

impl PaneKind {
    #[must_use]
    pub const fn label(self) -> &'static str {
        match self {
            Self::Terminal => "Terminal",
            Self::Editor => "Editor",
            Self::Chat => "Chat",
            Self::Browser => "Browser",
        }
    }
}

/// Per-pane reactive record.
#[derive(Clone, Debug)]
pub struct PaneItem {
    pub id: SharedString,
    pub kind: PaneKind,
    pub title: SharedString,
    pub subtitle: SharedString,
    pub focused: bool,
    pub lines: Vec<SharedString>,
}

/// Transient toast severity.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum ToastTone {
    Neutral,
    Success,
    Warning,
    Destructive,
}

/// Notice toast displayed above the shell or behind/over a modal.
#[derive(Clone, Debug)]
pub struct ToastItem {
    pub id: SharedString,
    pub title: SharedString,
    pub description: Option<SharedString>,
    pub action_label: Option<SharedString>,
    pub tone: ToastTone,
    pub over_modal: bool,
}

/// Global theme state entity so light/dark switches update only observers.
#[derive(Clone, Debug)]
pub struct ThemeState {
    pub scheme: ThemeScheme,
}

/// Fine-grained entity store matching the per-ID observation discipline.
pub struct AppStore {
    pub theme: Entity<ThemeState>,
    pub workspaces: HashMap<SharedString, Entity<WorkspaceItem>>,
    pub workspace_order: Entity<Vec<SharedString>>,
    pub tabs: HashMap<SharedString, Entity<TabItem>>,
    pub tab_order: Entity<Vec<SharedString>>,
    pub panes: HashMap<SharedString, Entity<PaneItem>>,
    pub active_workspace_id: Entity<Option<SharedString>>,
    pub active_tab_id: Entity<Option<SharedString>>,
    pub sidebar_open: Entity<bool>,
    pub right_sidebar_open: Entity<bool>,
    pub reduced_motion: Entity<bool>,
    pub toasts: Entity<Vec<ToastItem>>,
}

impl Global for AppStore {}

impl AppStore {
    pub fn init(cx: &mut App, scheme: ThemeScheme) -> &Self {
        cx.set_global(OrcaTheme::for_scheme(scheme));
        let store = Self {
            theme: cx.new(|_| ThemeState { scheme }),
            workspaces: HashMap::new(),
            workspace_order: cx.new(|_| Vec::new()),
            tabs: HashMap::new(),
            tab_order: cx.new(|_| Vec::new()),
            panes: HashMap::new(),
            active_workspace_id: cx.new(|_| None),
            active_tab_id: cx.new(|_| None),
            sidebar_open: cx.new(|_| true),
            right_sidebar_open: cx.new(|_| false),
            reduced_motion: cx.new(|_| false),
            toasts: cx.new(|_| Vec::new()),
        };
        cx.set_global(store);
        cx.global::<Self>()
    }

    pub fn set_scheme(cx: &mut App, scheme: ThemeScheme) {
        cx.set_global(OrcaTheme::for_scheme(scheme));
        if let Some(theme_entity) = cx.try_global::<Self>().map(|s| s.theme.clone()) {
            theme_entity.update(cx, |state, cx| {
                state.scheme = scheme;
                cx.notify();
            });
        }
    }

    pub fn upsert_workspace(cx: &mut App, item: WorkspaceItem) -> Entity<WorkspaceItem> {
        let id = item.id.clone();
        let existing = cx
            .try_global::<Self>()
            .and_then(|s| s.workspaces.get(&id).cloned());
        if let Some(entity) = existing {
            entity.update(cx, |slot, cx| {
                *slot = item;
                cx.notify();
            });
            return entity;
        }
        let entity = cx.new(|_| item);
        let order_entity = cx.global::<Self>().workspace_order.clone();
        cx.update_global::<Self, _>(|store, _| {
            store.workspaces.insert(id.clone(), entity.clone());
        });
        order_entity.update(cx, |order, cx| {
            if !order.contains(&id) {
                order.push(id);
                cx.notify();
            }
        });
        entity
    }

    pub fn upsert_tab(cx: &mut App, item: TabItem) -> Entity<TabItem> {
        let id = item.id.clone();
        let existing = cx
            .try_global::<Self>()
            .and_then(|s| s.tabs.get(&id).cloned());
        if let Some(entity) = existing {
            entity.update(cx, |slot, cx| {
                *slot = item;
                cx.notify();
            });
            return entity;
        }
        let entity = cx.new(|_| item);
        let order_entity = cx.global::<Self>().tab_order.clone();
        cx.update_global::<Self, _>(|store, _| {
            store.tabs.insert(id.clone(), entity.clone());
        });
        order_entity.update(cx, |order, cx| {
            if !order.contains(&id) {
                order.push(id);
                cx.notify();
            }
        });
        entity
    }

    pub fn upsert_pane(cx: &mut App, item: PaneItem) -> Entity<PaneItem> {
        let id = item.id.clone();
        let existing = cx
            .try_global::<Self>()
            .and_then(|s| s.panes.get(&id).cloned());
        if let Some(entity) = existing {
            entity.update(cx, |slot, cx| {
                *slot = item;
                cx.notify();
            });
            return entity;
        }
        let entity = cx.new(|_| item);
        cx.update_global::<Self, _>(|store, _| {
            store.panes.insert(id, entity.clone());
        });
        entity
    }

    pub fn select_workspace(cx: &mut App, workspace_id: Option<SharedString>) {
        let active = cx.global::<Self>().active_workspace_id.clone();
        active.update(cx, |slot, cx| {
            *slot = workspace_id;
            cx.notify();
        });
    }

    pub fn select_tab(cx: &mut App, tab_id: Option<SharedString>) {
        let active = cx.global::<Self>().active_tab_id.clone();
        active.update(cx, |slot, cx| {
            *slot = tab_id;
            cx.notify();
        });
    }

    pub fn toggle_sidebar(cx: &mut App) {
        let entity = cx.global::<Self>().sidebar_open.clone();
        entity.update(cx, |open, cx| {
            *open = !*open;
            cx.notify();
        });
    }

    pub fn toggle_right_sidebar(cx: &mut App) {
        let entity = cx.global::<Self>().right_sidebar_open.clone();
        entity.update(cx, |open, cx| {
            *open = !*open;
            cx.notify();
        });
    }

    pub fn push_toast(cx: &mut App, toast: ToastItem) {
        let entity = cx.global::<Self>().toasts.clone();
        entity.update(cx, |list, cx| {
            list.push(toast);
            cx.notify();
        });
    }

    #[must_use]
    pub fn workspace_entity(&self, id: &str) -> Option<Entity<WorkspaceItem>> {
        self.workspaces.get(id).cloned()
    }

    #[must_use]
    pub fn tab_entity(&self, id: &str) -> Option<Entity<TabItem>> {
        self.tabs.get(id).cloned()
    }

    #[must_use]
    pub fn pane_entity(&self, id: &str) -> Option<Entity<PaneItem>> {
        self.panes.get(id).cloned()
    }
}

/// Populate synthetic demo data for screenshots and headless verification.
/// Never touches real user data or files on disk.
pub fn seed_demo_state(cx: &mut App) {
    AppStore::upsert_workspace(
        cx,
        WorkspaceItem {
            id: "ws-orca-rust".into(),
            project: "orca".into(),
            name: "rust-t73-ui".into(),
            path: "/Users/demo/src/orca".into(),
            kind: WorkspaceKind::GitWorktree,
            branch: Some("kdbhalala/rust-t73-ui".into()),
            host: WorkspaceHostKind::Local,
            unread_count: 0,
            agent_working: true,
        },
    );
    AppStore::upsert_workspace(
        cx,
        WorkspaceItem {
            id: "ws-docs-folder".into(),
            project: "notes".into(),
            name: "design-docs".into(),
            path: "/Users/demo/notes/design-docs".into(),
            kind: WorkspaceKind::Folder,
            branch: None,
            host: WorkspaceHostKind::Local,
            unread_count: 2,
            agent_working: false,
        },
    );
    AppStore::upsert_workspace(
        cx,
        WorkspaceItem {
            id: "ws-ssh-api".into(),
            project: "orca-cloud".into(),
            name: "relay-edge".into(),
            path: "/srv/orca/relay-edge".into(),
            kind: WorkspaceKind::GitWorktree,
            branch: Some("main".into()),
            host: WorkspaceHostKind::Ssh,
            unread_count: 0,
            agent_working: false,
        },
    );

    AppStore::upsert_pane(
        cx,
        PaneItem {
            id: "pane-shell".into(),
            kind: PaneKind::Terminal,
            title: "zsh — rust-t73-ui".into(),
            subtitle: "local · 120×36".into(),
            focused: true,
            lines: vec![
                "~/src/orca (kdbhalala/rust-t73-ui) $ cargo check -p orca-ui".into(),
                "    Finished `dev` profile [unoptimized + debuginfo] target(s) in 1.42s".into(),
                "~/src/orca (kdbhalala/rust-t73-ui) $ _".into(),
            ],
        },
    );
    AppStore::upsert_pane(
        cx,
        PaneItem {
            id: "pane-editor".into(),
            kind: PaneKind::Editor,
            title: "shell.rs".into(),
            subtitle: "rust/crates/orca-ui/src/shell.rs".into(),
            focused: false,
            lines: vec![
                "pub struct AppShell {".into(),
                "    show_primitives: bool,".into(),
                "}".into(),
            ],
        },
    );
    AppStore::upsert_tab(
        cx,
        TabItem {
            id: "tab-terminal".into(),
            workspace_id: "ws-orca-rust".into(),
            title: "Shell".into(),
            pane_id: "pane-shell".into(),
            dirty: false,
        },
    );
    AppStore::upsert_tab(
        cx,
        TabItem {
            id: "tab-editor".into(),
            workspace_id: "ws-orca-rust".into(),
            title: "shell.rs".into(),
            pane_id: "pane-editor".into(),
            dirty: true,
        },
    );
    AppStore::select_workspace(cx, Some("ws-orca-rust".into()));
    AppStore::select_tab(cx, Some("tab-terminal".into()));
    let right_open = cx.global::<AppStore>().right_sidebar_open.clone();
    right_open.update(cx, |open, cx| {
        *open = true;
        cx.notify();
    });
    AppStore::push_toast(
        cx,
        ToastItem {
            id: "toast-seeded".into(),
            title: "Workspace ready".into(),
            description: Some("Loaded synthetic fixture state in headless mode.".into()),
            action_label: Some("Dismiss".into()),
            tone: ToastTone::Neutral,
            over_modal: false,
        },
    );
}
