//! Static keybinding definition table (split to stay under ~800 lines per file).

use crate::types::{KeybindingDefinition, KeybindingScope, PlatformBindings};

const fn def(
    id: &'static str,
    title: &'static str,
    group: &'static str,
    scope: KeybindingScope,
    default_bindings: PlatformBindings,
) -> KeybindingDefinition {
    KeybindingDefinition {
        id,
        title,
        group,
        scope,
        default_bindings,
        allow_in_terminal: false,
        allow_in_text_field_non_default: false,
        runs_in_chat_prompt: false,
        allow_bare_keybindings: false,
        allow_shift_only_keybindings: false,
        conflict_group: None,
        conflict_groups: &[],
        implicit_default_yields: false,
    }
}

pub(crate) const CORE_A: &[KeybindingDefinition] = &[
    // --- core 1 ---
    def(
        "worktree.quickOpen",
        "Go to File",
        "Global",
        KeybindingScope::Global,
        PlatformBindings::same(&["Mod+P"]),
    ),
    KeybindingDefinition {
        implicit_default_yields: true,
        conflict_group: Some(KeybindingScope::Global),
        ..def(
            "app.settings",
            "Open Settings",
            "Global",
            KeybindingScope::Global,
            PlatformBindings {
                darwin: &["Mod+Comma"],
                linux: &[],
                win32: &[],
            },
        )
    },
    def(
        "app.forceReload",
        "Force Reload",
        "Global",
        KeybindingScope::Global,
        PlatformBindings::same(&["Mod+Shift+R"]),
    ),
    def(
        "worktree.palette",
        "Search everything",
        "Global",
        KeybindingScope::Global,
        PlatformBindings {
            darwin: &["Mod+J"],
            linux: &["Mod+Shift+J"],
            win32: &["Mod+Shift+J"],
        },
    ),
    KeybindingDefinition {
        allow_in_text_field_non_default: true,
        runs_in_chat_prompt: true,
        ..def(
            "worktree.navigateUp",
            "Previous worktree",
            "Global",
            KeybindingScope::Global,
            PlatformBindings::same(&["Mod+Shift+ArrowUp"]),
        )
    },
    KeybindingDefinition {
        allow_in_text_field_non_default: true,
        runs_in_chat_prompt: true,
        ..def(
            "worktree.navigateDown",
            "Next worktree",
            "Global",
            KeybindingScope::Global,
            PlatformBindings::same(&["Mod+Shift+ArrowDown"]),
        )
    },
    def(
        "workspace.create",
        "Create worktree",
        "Global",
        KeybindingScope::Global,
        PlatformBindings::same(&["Mod+N", "Mod+Shift+N"]),
    ),
    def(
        "workspace.rename",
        "Rename worktree",
        "Global",
        KeybindingScope::Global,
        PlatformBindings {
            darwin: &["Mod+Alt+R"],
            linux: &[],
            win32: &[],
        },
    ),
    def(
        "workspace.delete",
        "Delete Selected Workspace",
        "Global",
        KeybindingScope::Global,
        PlatformBindings::same(&["Mod+Shift+Backspace"]),
    ),
    KeybindingDefinition {
        allow_in_terminal: true,
        ..def(
            "workspace.openBoard",
            "Toggle Workspace Board",
            "Global",
            KeybindingScope::Global,
            PlatformBindings::same(&[]),
        )
    },
    KeybindingDefinition {
        allow_in_terminal: true,
        ..def(
            "dashboard.toggle",
            "Toggle Agent Dashboard",
            "Global",
            KeybindingScope::Global,
            PlatformBindings::same(&[]),
        )
    },
    def(
        "workspace.selectByIndex",
        "Select Workspace 1–9",
        "Global",
        KeybindingScope::Global,
        PlatformBindings::same(&["Mod+1"]),
    ),
    def(
        "voice.dictation",
        "Dictation",
        "Global",
        KeybindingScope::Global,
        PlatformBindings::same(&["Mod+E"]),
    ),
    def(
        "view.tasks",
        "Open Tasks",
        "Global",
        KeybindingScope::Global,
        PlatformBindings::same(&[]),
    ),
    def(
        "view.plugins",
        "Open Plugins",
        "Global",
        KeybindingScope::Global,
        PlatformBindings {
            darwin: &["Mod+Alt+X"],
            linux: &["Mod+Shift+Y"],
            win32: &["Mod+Shift+Y"],
        },
    ),
    def(
        "sidebar.left.toggle",
        "Toggle Sidebar",
        "Global",
        KeybindingScope::Global,
        PlatformBindings::same(&["Mod+B"]),
    ),
    def(
        "sidebar.right.toggle",
        "Toggle Right Sidebar",
        "Global",
        KeybindingScope::Global,
        PlatformBindings::same(&["Mod+L"]),
    ),
    def(
        "sidebar.explorer.toggle",
        "Show Explorer",
        "Global",
        KeybindingScope::Global,
        PlatformBindings::same(&["Mod+Shift+E"]),
    ),
    def(
        "sidebar.search.toggle",
        "Show Search",
        "Global",
        KeybindingScope::Global,
        PlatformBindings::same(&["Mod+Shift+F"]),
    ),
    def(
        "sidebar.sourceControl.toggle",
        "Show Source Control",
        "Global",
        KeybindingScope::Global,
        PlatformBindings::same(&["Mod+Shift+G"]),
    ),
    def(
        "sidebar.checks.toggle",
        "Show Checks",
        "Global",
        KeybindingScope::Global,
        PlatformBindings::same(&[]),
    ),
    def(
        "sidebar.ports.toggle",
        "Show Ports",
        "Global",
        KeybindingScope::Global,
        PlatformBindings {
            darwin: &["Mod+Shift+I"],
            linux: &[],
            win32: &[],
        },
    ),
    def(
        "sidebar.sleepingWorkspaces.toggle",
        "Toggle Sleeping Workspaces",
        "Global",
        KeybindingScope::Global,
        PlatformBindings::same(&[]),
    ),
    def(
        "sidebar.focusWorktreeList",
        "Focus worktree list",
        "Global",
        KeybindingScope::Global,
        PlatformBindings::same(&["Mod+Shift+0"]),
    ),
    KeybindingDefinition {
        allow_in_terminal: true,
        ..def(
            "floatingTerminal.toggle",
            "Toggle Floating Terminal",
            "Global",
            KeybindingScope::Global,
            PlatformBindings::same(&["Mod+Alt+A"]),
        )
    },
    KeybindingDefinition {
        allow_in_terminal: true,
        ..def(
            "floatingWorkspace.maximize",
            "Maximize Floating Workspace Panel",
            "Global",
            KeybindingScope::Global,
            PlatformBindings {
                darwin: &["Mod+Alt+Shift+A"],
                linux: &[],
                win32: &[],
            },
        )
    },
    // --- core 2 ---
    KeybindingDefinition {
        allow_in_terminal: true,
        ..def(
            "floatingWorkspace.minimize",
            "Minimize Floating Workspace Panel",
            "Global",
            KeybindingScope::Global,
            PlatformBindings::same(&[]),
        )
    },
    def(
        "zoom.in",
        "Zoom In",
        "Global",
        KeybindingScope::Global,
        PlatformBindings::same(&["Mod+Equal", "Mod+Shift+Plus", "Mod+NumpadAdd"]),
    ),
    def(
        "zoom.out",
        "Zoom Out",
        "Global",
        KeybindingScope::Global,
        PlatformBindings::same(&["Mod+Minus", "Mod+NumpadSubtract"]),
    ),
    def(
        "zoom.reset",
        "Reset Size",
        "Global",
        KeybindingScope::Global,
        PlatformBindings::same(&["Mod+0"]),
    ),
    def(
        "worktree.history.back",
        "Worktree History Back",
        "Global",
        KeybindingScope::Global,
        PlatformBindings {
            darwin: &["Mod+Alt+ArrowLeft"],
            linux: &["Mod+Alt+Minus", "Mod+Alt+ArrowLeft"],
            win32: &["Mod+Alt+ArrowLeft", "Mod+Alt+Minus"],
        },
    ),
    def(
        "worktree.history.forward",
        "Worktree History Forward",
        "Global",
        KeybindingScope::Global,
        PlatformBindings {
            darwin: &["Mod+Alt+ArrowRight"],
            linux: &["Mod+Alt+Equal", "Mod+Alt+ArrowRight"],
            win32: &["Mod+Alt+ArrowRight", "Mod+Alt+Equal"],
        },
    ),
    def(
        "tab.newTerminal",
        "New terminal tab",
        "Tabs",
        KeybindingScope::Tabs,
        PlatformBindings::same(&["Mod+T"]),
    ),
    def(
        "tab.newAgent",
        "New agent tab (default agent)",
        "Tabs",
        KeybindingScope::Tabs,
        PlatformBindings {
            darwin: &["Mod+Alt+T"],
            linux: &[],
            win32: &[],
        },
    ),
    def(
        "tab.newBrowser",
        "New browser tab",
        "Tabs",
        KeybindingScope::Tabs,
        PlatformBindings::same(&["Mod+Shift+B"]),
    ),
    def(
        "tab.newBrowserSplitRight",
        "New browser tab in right split",
        "Tabs",
        KeybindingScope::Tabs,
        PlatformBindings {
            darwin: &["Mod+Alt+B"],
            linux: &[],
            win32: &[],
        },
    ),
    def(
        "tab.newSimulator",
        "New mobile emulator tab",
        "Tabs",
        KeybindingScope::Tabs,
        PlatformBindings {
            darwin: &["Mod+Alt+Shift+E"],
            linux: &[],
            win32: &[],
        },
    ),
    def(
        "tab.newMarkdown",
        "New markdown tab",
        "Tabs",
        KeybindingScope::Tabs,
        PlatformBindings::same(&["Mod+Shift+M"]),
    ),
    def(
        "tab.openMarkdown",
        "Open markdown tab",
        "Tabs",
        KeybindingScope::Tabs,
        PlatformBindings::same(&["Mod+Shift+O"]),
    ),
    def(
        "tab.close",
        "Close active tab",
        "Tabs",
        KeybindingScope::Tabs,
        PlatformBindings::same(&["Mod+W"]),
    ),
    def(
        "tab.closeAll",
        "Close all editor tabs",
        "Tabs",
        KeybindingScope::Tabs,
        PlatformBindings::same(&["Mod+Alt+W"]),
    ),
    def(
        "tab.rename",
        "Rename active tab",
        "Tabs",
        KeybindingScope::Tabs,
        PlatformBindings {
            darwin: &["Mod+R"],
            linux: &[],
            win32: &[],
        },
    ),
    def(
        "tab.reopenClosed",
        "Reopen closed tab",
        "Tabs",
        KeybindingScope::Tabs,
        PlatformBindings::same(&["Mod+Shift+T"]),
    ),
    def(
        "tab.nextSameType",
        "Next tab (same type)",
        "Tab Navigation",
        KeybindingScope::Tabs,
        PlatformBindings::same(&["Mod+Alt+BracketRight"]),
    ),
    def(
        "tab.previousSameType",
        "Previous tab (same type)",
        "Tab Navigation",
        KeybindingScope::Tabs,
        PlatformBindings::same(&["Mod+Alt+BracketLeft"]),
    ),
    def(
        "tab.nextAllTypes",
        "Next tab (all types)",
        "Tab Navigation",
        KeybindingScope::Tabs,
        PlatformBindings::same(&["Mod+Shift+BracketRight"]),
    ),
    def(
        "tab.previousAllTypes",
        "Previous tab (all types)",
        "Tab Navigation",
        KeybindingScope::Tabs,
        PlatformBindings::same(&["Mod+Shift+BracketLeft"]),
    ),
    KeybindingDefinition {
        allow_in_terminal: true,
        ..def(
            "tab.previousRecent",
            "Previous recent tab",
            "Tab Navigation",
            KeybindingScope::Tabs,
            PlatformBindings::same(&["Ctrl+Tab"]),
        )
    },
    KeybindingDefinition {
        allow_in_terminal: true,
        ..def(
            "tab.nextTerminal",
            "Next terminal tab",
            "Tab Navigation",
            KeybindingScope::Tabs,
            PlatformBindings::same(&["Ctrl+PageDown"]),
        )
    },
    KeybindingDefinition {
        allow_in_terminal: true,
        ..def(
            "tab.previousTerminal",
            "Previous terminal tab",
            "Tab Navigation",
            KeybindingScope::Tabs,
            PlatformBindings::same(&["Ctrl+PageUp"]),
        )
    },
    def(
        "tab.selectByIndex",
        "Select Tab 1–9",
        "Tab Navigation",
        KeybindingScope::Tabs,
        PlatformBindings {
            darwin: &["Ctrl+1"],
            linux: &["Alt+1"],
            win32: &["Alt+1"],
        },
    ),
    KeybindingDefinition {
        conflict_group: Some(KeybindingScope::Global),
        ..def(
            "tab.openQuickCommandsMenu",
            "Toggle Quick Commands menu",
            "Quick Commands",
            KeybindingScope::Tabs,
            PlatformBindings::same(&[]),
        )
    },
    def(
        "browser.find",
        "Find in Browser",
        "Browser",
        KeybindingScope::Browser,
        PlatformBindings::same(&["Mod+F"]),
    ),
    def(
        "browser.back",
        "Go Back in Browser",
        "Browser",
        KeybindingScope::Browser,
        PlatformBindings {
            darwin: &["Mod+BracketLeft"],
            linux: &["Alt+ArrowLeft"],
            win32: &["Alt+ArrowLeft"],
        },
    ),
    def(
        "browser.forward",
        "Go Forward in Browser",
        "Browser",
        KeybindingScope::Browser,
        PlatformBindings {
            darwin: &["Mod+BracketRight"],
            linux: &["Alt+ArrowRight"],
            win32: &["Alt+ArrowRight"],
        },
    ),
    def(
        "browser.showHistory",
        "Show Browser History",
        "Browser",
        KeybindingScope::Browser,
        PlatformBindings {
            darwin: &["Mod+Y"],
            linux: &["Mod+H"],
            win32: &["Mod+H"],
        },
    ),
];
