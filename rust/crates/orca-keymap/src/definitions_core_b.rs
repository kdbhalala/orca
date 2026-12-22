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

const WINDOWS_LINUX_TOGGLE_CHAT: &[&str] = &["Mod+Shift+F11", "Mod+Shift+J"];

pub(crate) const CORE_B: &[KeybindingDefinition] = &[
    // --- core 3 ---
    def(
        "browser.reload",
        "Reload Browser Page",
        "Browser",
        KeybindingScope::Browser,
        PlatformBindings::same(&["Mod+R"]),
    ),
    def(
        "browser.hardReload",
        "Hard Reload Browser Page",
        "Browser",
        KeybindingScope::Browser,
        PlatformBindings::same(&["Mod+Shift+R"]),
    ),
    def(
        "browser.focusAddressBar",
        "Focus Browser Address Bar",
        "Browser",
        KeybindingScope::Browser,
        PlatformBindings::same(&["Mod+L"]),
    ),
    def(
        "browser.grabElement",
        "Grab Page Element",
        "Browser",
        KeybindingScope::Browser,
        PlatformBindings::same(&["Mod+C"]),
    ),
    def(
        "browser.annotateElement",
        "Annotate Page Element",
        "Browser",
        KeybindingScope::Browser,
        PlatformBindings {
            darwin: &["Mod+Shift+C"],
            linux: &["Alt+Shift+N"],
            win32: &["Alt+Shift+N"],
        },
    ),
    def(
        "editor.find",
        "Find in editor",
        "Editors",
        KeybindingScope::Editor,
        PlatformBindings::same(&["Mod+F"]),
    ),
    def(
        "editor.replace",
        "Replace in editor",
        "Editors",
        KeybindingScope::Editor,
        PlatformBindings {
            darwin: &["Mod+Alt+F"],
            linux: &["Mod+H"],
            win32: &["Mod+H"],
        },
    ),
    def(
        "editor.save",
        "Save File",
        "Editors",
        KeybindingScope::Editor,
        PlatformBindings::same(&["Mod+S"]),
    ),
    def(
        "editor.markdownPreview",
        "Show Markdown Preview",
        "Editors",
        KeybindingScope::Editor,
        PlatformBindings::same(&["Mod+Shift+V"]),
    ),
    def(
        "editor.toggleWordWrap",
        "Toggle Word Wrap",
        "Editors",
        KeybindingScope::Editor,
        PlatformBindings::same(&["Alt+Z"]),
    ),
    def(
        "editor.toggleChangesView",
        "Toggle Changes View",
        "Editors",
        KeybindingScope::Editor,
        PlatformBindings::same(&[]),
    ),
    def(
        "editor.copyContext",
        "Copy Context",
        "Editors",
        KeybindingScope::Editor,
        PlatformBindings::same(&["Mod+Alt+C"]),
    ),
    KeybindingDefinition {
        allow_bare_keybindings: true,
        ..def(
            "editor.previousChange",
            "Go to Previous Change",
            "Editors",
            KeybindingScope::Editor,
            PlatformBindings::same(&["Shift+F7"]),
        )
    },
    KeybindingDefinition {
        allow_bare_keybindings: true,
        ..def(
            "editor.nextChange",
            "Go to Next Change",
            "Editors",
            KeybindingScope::Editor,
            PlatformBindings::same(&["F7"]),
        )
    },
    def(
        "editor.addReviewNote",
        "Add Review Note",
        "Editors",
        KeybindingScope::Editor,
        PlatformBindings::same(&["Mod+Shift+A"]),
    ),
    KeybindingDefinition {
        conflict_group: Some(KeybindingScope::Editor),
        ..def(
            "sourceControl.sendReviewNotes",
            "Send Review Notes to Agent",
            "Global",
            KeybindingScope::Global,
            PlatformBindings::same(&[]),
        )
    },
    def(
        "fileExplorer.undo",
        "Undo file operation",
        "File Explorer",
        KeybindingScope::FileExplorer,
        PlatformBindings::same(&["Mod+Z"]),
    ),
    def(
        "fileExplorer.redo",
        "Redo file operation",
        "File Explorer",
        KeybindingScope::FileExplorer,
        PlatformBindings {
            darwin: &["Mod+Shift+Z"],
            linux: &["Mod+Shift+Z", "Ctrl+Y"],
            win32: &["Mod+Shift+Z", "Ctrl+Y"],
        },
    ),
    def(
        "fileExplorer.copyPath",
        "Copy file path",
        "File Explorer",
        KeybindingScope::FileExplorer,
        PlatformBindings {
            darwin: &["Mod+Alt+C"],
            linux: &["Alt+Shift+C"],
            win32: &["Alt+Shift+C"],
        },
    ),
    def(
        "fileExplorer.copyRelativePath",
        "Copy relative file path",
        "File Explorer",
        KeybindingScope::FileExplorer,
        PlatformBindings::same(&["Mod+Alt+Shift+C"]),
    ),
    KeybindingDefinition {
        allow_bare_keybindings: true,
        ..def(
            "fileExplorer.delete",
            "Delete file",
            "File Explorer",
            KeybindingScope::FileExplorer,
            PlatformBindings {
                darwin: &["Mod+Backspace", "Delete"],
                linux: &["Delete"],
                win32: &["Delete"],
            },
        )
    },
    def(
        "fileExplorer.toggleDotfiles",
        "Toggle dotfiles",
        "File Explorer",
        KeybindingScope::FileExplorer,
        PlatformBindings::same(&["Mod+Shift+Period"]),
    ),
    def(
        "settings.search",
        "Search Settings",
        "Settings",
        KeybindingScope::Settings,
        PlatformBindings::same(&["Mod+F"]),
    ),
    def(
        "page.search",
        "Search this page",
        "Global",
        KeybindingScope::Global,
        PlatformBindings::same(&["Mod+F"]),
    ),
    def(
        "terminal.copySelection",
        "Copy terminal selection",
        "Terminal Panes",
        KeybindingScope::Terminal,
        PlatformBindings {
            darwin: &["Mod+C"],
            linux: &["Ctrl+Shift+C", "Ctrl+C"],
            win32: &["Ctrl+Shift+C", "Ctrl+C"],
        },
    ),
    def(
        "terminal.selectAll",
        "Select all terminal text",
        "Terminal Panes",
        KeybindingScope::Terminal,
        PlatformBindings {
            darwin: &["Mod+A"],
            linux: &["Ctrl+Shift+A"],
            win32: &["Ctrl+Shift+A"],
        },
    ),
    def(
        "terminal.paste",
        "Paste into terminal",
        "Terminal Panes",
        KeybindingScope::Terminal,
        PlatformBindings {
            darwin: &["Mod+V"],
            linux: &["Ctrl+V", "Ctrl+Shift+V", "Shift+Insert"],
            win32: &["Ctrl+V", "Ctrl+Shift+V", "Shift+Insert"],
        },
    ),
    def(
        "terminal.search",
        "Search active pane",
        "Terminal Panes",
        KeybindingScope::Terminal,
        PlatformBindings::same(&["Mod+F"]),
    ),
    def(
        "terminal.clear",
        "Clear active pane",
        "Terminal Panes",
        KeybindingScope::Terminal,
        PlatformBindings::same(&[]),
    ),
    def(
        "terminal.focusNextPane",
        "Focus next pane",
        "Terminal Panes",
        KeybindingScope::Terminal,
        PlatformBindings::same(&["Mod+BracketRight"]),
    ),
    // --- core 4 ---
    def(
        "terminal.focusPreviousPane",
        "Focus previous pane",
        "Terminal Panes",
        KeybindingScope::Terminal,
        PlatformBindings::same(&["Mod+BracketLeft"]),
    ),
    def(
        "terminal.equalizePaneSizes",
        "Equalize pane sizes",
        "Terminal Panes",
        KeybindingScope::Terminal,
        PlatformBindings::same(&[]),
    ),
    def(
        "terminal.expandPane",
        "Expand / collapse pane",
        "Terminal Panes",
        KeybindingScope::Terminal,
        PlatformBindings::same(&["Mod+Shift+Enter"]),
    ),
    def(
        "terminal.setTitle",
        "Set Title…",
        "Terminal Panes",
        KeybindingScope::Terminal,
        PlatformBindings::same(&[]),
    ),
    def(
        "sidebar.projects.toggleCollapse",
        "Collapse / Expand All Projects",
        "Global",
        KeybindingScope::Global,
        PlatformBindings {
            darwin: &["Mod+Alt+P"],
            linux: &["Mod+Shift+H"],
            win32: &["Mod+Shift+H"],
        },
    ),
    def(
        "chat.find",
        "Find in chat",
        "Chat",
        KeybindingScope::Chat,
        PlatformBindings::same(&["Mod+F"]),
    ),
    KeybindingDefinition {
        conflict_groups: &[
            KeybindingScope::Global,
            KeybindingScope::Tabs,
            KeybindingScope::Terminal,
            KeybindingScope::Chat,
            KeybindingScope::FileExplorer,
        ],
        implicit_default_yields: true,
        ..def(
            "terminal.toggleNativeChat",
            "Switch between Chat UI and terminal",
            "Chat",
            KeybindingScope::Terminal,
            PlatformBindings {
                darwin: &["Mod+Shift+J"],
                linux: WINDOWS_LINUX_TOGGLE_CHAT,
                win32: WINDOWS_LINUX_TOGGLE_CHAT,
            },
        )
    },
    def(
        "sidebar.childWorkspaces.toggle",
        "Toggle Child Workspaces",
        "Global",
        KeybindingScope::Global,
        PlatformBindings::same(&[]),
    ),
    def(
        "terminal.clearPaneTitle",
        "Clear Pane Title",
        "Terminal Panes",
        KeybindingScope::Terminal,
        PlatformBindings::same(&[]),
    ),
    def(
        "terminal.copySessionId",
        "Copy Session ID",
        "Terminal Panes",
        KeybindingScope::Terminal,
        PlatformBindings::same(&[]),
    ),
    def(
        "terminal.closePane",
        "Close active pane",
        "Terminal Panes",
        KeybindingScope::Terminal,
        PlatformBindings::same(&["Mod+W"]),
    ),
    def(
        "terminal.splitRight",
        "Split terminal right",
        "Terminal Panes",
        KeybindingScope::Terminal,
        PlatformBindings {
            darwin: &["Mod+D"],
            linux: &["Mod+Shift+D"],
            win32: &["Mod+Shift+D"],
        },
    ),
    def(
        "terminal.splitDown",
        "Split terminal down",
        "Terminal Panes",
        KeybindingScope::Terminal,
        PlatformBindings {
            darwin: &["Mod+Shift+D"],
            linux: &["Alt+Shift+D"],
            win32: &["Alt+Shift+D"],
        },
    ),
    KeybindingDefinition {
        allow_shift_only_keybindings: true,
        ..def(
            "terminal.switchInputSource",
            "Switch input source / language (native)",
            "Terminal Panes",
            KeybindingScope::Terminal,
            PlatformBindings::same(&[]),
        )
    },
    def(
        "tab.moveLeft",
        "Move active tab left",
        "Tabs",
        KeybindingScope::Tabs,
        PlatformBindings::same(&[]),
    ),
    def(
        "tab.moveRight",
        "Move active tab right",
        "Tabs",
        KeybindingScope::Tabs,
        PlatformBindings::same(&[]),
    ),
    KeybindingDefinition {
        conflict_groups: &[
            KeybindingScope::Global,
            KeybindingScope::Tabs,
            KeybindingScope::BotItem,
        ],
        ..def(
            "botItem.back",
            "Back to Items",
            "Bots",
            KeybindingScope::BotItem,
            PlatformBindings {
                darwin: &["Mod+BracketLeft"],
                linux: &["Alt+ArrowLeft"],
                win32: &["Alt+ArrowLeft"],
            },
        )
    },
    KeybindingDefinition {
        conflict_groups: &[
            KeybindingScope::Global,
            KeybindingScope::Tabs,
            KeybindingScope::BotItem,
        ],
        ..def(
            "botItem.previous",
            "Previous item",
            "Bots",
            KeybindingScope::BotItem,
            PlatformBindings::same(&["Mod+Alt+ArrowUp"]),
        )
    },
    KeybindingDefinition {
        conflict_groups: &[
            KeybindingScope::Global,
            KeybindingScope::Tabs,
            KeybindingScope::BotItem,
        ],
        ..def(
            "botItem.next",
            "Next item",
            "Bots",
            KeybindingScope::BotItem,
            PlatformBindings::same(&["Mod+Alt+ArrowDown"]),
        )
    },
    def(
        "editor.navigateBack",
        "Navigate Back",
        "Editors",
        KeybindingScope::Editor,
        PlatformBindings {
            darwin: &["Ctrl+Minus"],
            linux: &["Alt+ArrowLeft"],
            win32: &["Alt+ArrowLeft"],
        },
    ),
    def(
        "editor.navigateForward",
        "Navigate Forward",
        "Editors",
        KeybindingScope::Editor,
        PlatformBindings {
            darwin: &["Ctrl+Shift+Underscore", "Ctrl+Shift+Minus"],
            linux: &["Alt+ArrowRight"],
            win32: &["Alt+ArrowRight"],
        },
    ),
    def(
        "editor.goToSymbolInWorkspace",
        "Go to Symbol in Workspace",
        "Editors",
        KeybindingScope::Editor,
        PlatformBindings::same(&["Mod+Shift+S"]),
    ),
];
