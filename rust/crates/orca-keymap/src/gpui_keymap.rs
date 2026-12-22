//! GPUI `Keymap` integration, typed `orca` actions, and O(1) fast-path dispatcher.

use std::collections::HashMap;
use std::time::{Duration, Instant};

use gpui::{Action, App, Global, KeyBinding, Keystroke, actions};

use crate::definitions::{get_effective_bindings, is_active_in_context, keybinding_definitions};
use crate::layout::{
    DetectedLayoutCategory, EffectiveMacOptionAsAlt, KeyboardLayoutSnapshot, MacOptionAsAltSetting,
    detect_option_as_alt_from_snapshot, effective_mac_option_as_alt,
    keybinding_parsed_matches_input, read_current_keyboard_layout,
};
use crate::parser::parse_keybinding;
use crate::types::{
    KeybindingContext, KeybindingFileSnapshot, KeybindingInput, KeybindingMatchOptions,
    KeybindingOverrides, KeybindingScope, ParsedKeybinding, Platform, TerminalShortcutPolicy,
};

actions!(
    orca,
    [
        About,
        CheckForUpdates,
        OpenSettings,
        QuitCompletely,
        Quit,
        Hide,
        HideOthers,
        ShowAll,
        Undo,
        Redo,
        Cut,
        Copy,
        Paste,
        SelectAll,
        Reload,
        ForceReload,
        ToggleDevTools,
        ResetSize,
        ZoomIn,
        ZoomOut,
        OpenWorktreePalette,
        QuickOpen,
        CreateWorkspace,
        ToggleFullScreen,
        ToggleLeftSidebar,
        ToggleRightSidebar,
        ToggleStatusBar,
        ToggleTasksButton,
        ToggleAutomationsButton,
        ToggleMobileButton,
        ToggleTitlebarAppName,
        MinimizeWindow,
        ZoomWindow,
        MoveWorkspaceToNewWindow,
        MoveTabToNewWindow,
        MoveBackToMainWindow,
        FocusMainWindow,
        BringAllToFront,
        ReportCrash,
        ExploreOrca,
        GettingStarted,
        TerminalSearch,
        TerminalSearchNext,
        TerminalSearchPrev,
        TerminalClear,
        TerminalSplitRight,
        TerminalSplitDown,
        TerminalClosePane,
        TerminalFocusNextPane,
        TerminalFocusPrevPane,
        ToggleFloatingTerminal,
        NewTerminalTab,
        CloseTab,
        ReopenClosedTab,
        NextTabSameType,
        PrevTabSameType,
        NextTabAllTypes,
        PrevTabAllTypes,
        PreviousRecentTab,
    ]
);

/// Convert an Orca action ID to a boxed GPUI `Action` for `cx.bind_keys`.
#[must_use]
pub fn action_for_id(action_id: &str) -> Option<Box<dyn Action>> {
    let boxed: Box<dyn Action> = match action_id {
        "app.settings" => Box::new(OpenSettings),
        "app.forceReload" => Box::new(ForceReload),
        "worktree.quickOpen" => Box::new(QuickOpen),
        "worktree.palette" => Box::new(OpenWorktreePalette),
        "workspace.create" => Box::new(CreateWorkspace),
        "sidebar.left.toggle" => Box::new(ToggleLeftSidebar),
        "sidebar.right.toggle" => Box::new(ToggleRightSidebar),
        "zoom.in" => Box::new(ZoomIn),
        "zoom.out" => Box::new(ZoomOut),
        "zoom.reset" => Box::new(ResetSize),
        "floatingTerminal.toggle" => Box::new(ToggleFloatingTerminal),
        "tab.newTerminal" => Box::new(NewTerminalTab),
        "tab.close" => Box::new(CloseTab),
        "tab.reopenClosed" => Box::new(ReopenClosedTab),
        "tab.nextSameType" => Box::new(NextTabSameType),
        "tab.previousSameType" => Box::new(PrevTabSameType),
        "tab.nextAllTypes" => Box::new(NextTabAllTypes),
        "tab.previousAllTypes" => Box::new(PrevTabAllTypes),
        "tab.previousRecent" => Box::new(PreviousRecentTab),
        "terminal.copySelection" => Box::new(Copy),
        "terminal.selectAll" => Box::new(SelectAll),
        "terminal.paste" => Box::new(Paste),
        "terminal.search" => Box::new(TerminalSearch),
        "terminal.clear" => Box::new(TerminalClear),
        "terminal.focusNextPane" => Box::new(TerminalFocusNextPane),
        "terminal.focusPreviousPane" => Box::new(TerminalFocusPrevPane),
        "terminal.closePane" => Box::new(TerminalClosePane),
        "terminal.splitRight" => Box::new(TerminalSplitRight),
        "terminal.splitDown" => Box::new(TerminalSplitDown),
        _ => return None,
    };
    Some(boxed)
}

/// Convert an Orca keybinding string (e.g. `Mod+Shift+BracketRight`) into GPUI keystroke syntax
/// (e.g. `cmd-shift-]` on macOS, `ctrl-shift-]` on Linux/Windows).
#[must_use]
pub fn binding_to_gpui_keystroke(binding: &str, platform: Platform) -> Option<String> {
    let parsed = parse_keybinding(binding)?;
    if parsed.double_tap_modifier.is_some() {
        return None;
    }
    let key = orca_key_to_gpui_key(&parsed.key)?;
    let mut parts = Vec::with_capacity(5);
    let is_mac = platform.is_mac();
    if parsed.control || (parsed.mod_key && !is_mac) {
        parts.push("ctrl");
    }
    if parsed.alt {
        parts.push("alt");
    }
    if parsed.shift {
        parts.push("shift");
    }
    if parsed.meta || (parsed.mod_key && is_mac) {
        parts.push("cmd");
    }
    parts.push(key);
    Some(parts.join("-"))
}

fn orca_key_to_gpui_key(token: &str) -> Option<&'static str> {
    if token.len() == 1 {
        let b = token.as_bytes()[0];
        if b.is_ascii_uppercase() {
            return Some(LOWER_ASCII[(b - b'A') as usize]);
        }
        if b.is_ascii_digit() {
            return Some(DIGITS[(b - b'0') as usize]);
        }
    }
    match token {
        "BracketLeft" => Some("["),
        "BracketRight" => Some("]"),
        "Minus" => Some("-"),
        "Underscore" => Some("_"),
        "Equal" => Some("="),
        "Plus" => Some("+"),
        "Comma" => Some(","),
        "Period" => Some("."),
        "Slash" => Some("/"),
        "Backslash" => Some("\\"),
        "Semicolon" => Some(";"),
        "Quote" => Some("'"),
        "Backquote" => Some("`"),
        "Enter" => Some("enter"),
        "Escape" => Some("escape"),
        "Tab" => Some("tab"),
        "Space" => Some("space"),
        "Backspace" => Some("backspace"),
        "Delete" => Some("delete"),
        "Insert" => Some("insert"),
        "Home" => Some("home"),
        "End" => Some("end"),
        "PageUp" => Some("pageup"),
        "PageDown" => Some("pagedown"),
        "ArrowLeft" => Some("left"),
        "ArrowRight" => Some("right"),
        "ArrowUp" => Some("up"),
        "ArrowDown" => Some("down"),
        "F1" => Some("f1"),
        "F2" => Some("f2"),
        "F3" => Some("f3"),
        "F4" => Some("f4"),
        "F5" => Some("f5"),
        "F6" => Some("f6"),
        "F7" => Some("f7"),
        "F8" => Some("f8"),
        "F9" => Some("f9"),
        "F10" => Some("f10"),
        "F11" => Some("f11"),
        "F12" => Some("f12"),
        "F13" => Some("f13"),
        "F14" => Some("f14"),
        "F15" => Some("f15"),
        "F16" => Some("f16"),
        "F17" => Some("f17"),
        "F18" => Some("f18"),
        "F19" => Some("f19"),
        "F20" => Some("f20"),
        "NumpadAdd" => Some("+"),
        "NumpadSubtract" => Some("-"),
        _ => None,
    }
}

const LOWER_ASCII: [&str; 26] = [
    "a", "b", "c", "d", "e", "f", "g", "h", "i", "j", "k", "l", "m", "n", "o", "p", "q", "r", "s",
    "t", "u", "v", "w", "x", "y", "z",
];

const DIGITS: [&str; 10] = ["0", "1", "2", "3", "4", "5", "6", "7", "8", "9"];

fn scope_to_gpui_context(scope: KeybindingScope) -> Option<&'static str> {
    match scope {
        KeybindingScope::Terminal => Some("Terminal"),
        KeybindingScope::Editor => Some("Editor"),
        KeybindingScope::Browser => Some("Browser"),
        KeybindingScope::Chat => Some("Chat"),
        KeybindingScope::FileExplorer => Some("FileExplorer"),
        KeybindingScope::Settings => Some("Settings"),
        KeybindingScope::Global
        | KeybindingScope::Tabs
        | KeybindingScope::Composer
        | KeybindingScope::BotItem => None,
    }
}

/// Build GPUI `KeyBinding` entries from an effective snapshot.
#[must_use]
pub fn build_gpui_bindings(snapshot: &KeybindingFileSnapshot, cx: &App) -> Vec<KeyBinding> {
    let mut bindings = Vec::new();
    for def in keybinding_definitions() {
        let Some(action) = action_for_id(def.id) else {
            continue;
        };
        let context = scope_to_gpui_context(def.scope)
            .and_then(|s| gpui::KeyBindingContextPredicate::parse(s).ok())
            .map(std::rc::Rc::new);
        let effective = get_effective_bindings(def.id, snapshot.platform, &snapshot.overrides);
        for binding in effective {
            if let Some(gpui_ks) = binding_to_gpui_keystroke(&binding, snapshot.platform)
                && let Ok(kb) = KeyBinding::load(
                    &gpui_ks,
                    action.boxed_clone(),
                    context.clone(),
                    true,
                    None,
                    cx,
                )
            {
                bindings.push(kb);
            }
        }
    }
    bindings
}

/// Install the effective keymap into GPUI via `cx.bind_keys`.
pub fn install_gpui_keymap(cx: &mut App, snapshot: &KeybindingFileSnapshot) {
    let bindings = build_gpui_bindings(snapshot, cx);
    cx.bind_keys(bindings);
}

#[derive(Clone, Debug)]
struct DispatchEntry {
    action_id: &'static str,
    scope: KeybindingScope,
    allow_in_terminal: bool,
    parsed: ParsedKeybinding,
}

/// Pre-indexed keybinding matcher targeting sub-microsecond (< 0.1 ms) dispatch latency.
#[derive(Clone, Debug)]
pub struct KeybindingDispatcher {
    platform: Platform,
    fast_index: HashMap<(u8, String), Vec<DispatchEntry>>,
    fallback_entries: Vec<DispatchEntry>,
}

const MOD_META: u8 = 1 << 0;
const MOD_CTRL: u8 = 1 << 1;
const MOD_ALT: u8 = 1 << 2;
const MOD_SHIFT: u8 = 1 << 3;

impl KeybindingDispatcher {
    #[must_use]
    pub fn from_overrides(platform: Platform, overrides: &KeybindingOverrides) -> Self {
        let mut fast_index: HashMap<(u8, String), Vec<DispatchEntry>> = HashMap::new();
        let mut fallback_entries = Vec::new();
        let is_mac = platform.is_mac();

        for def in keybinding_definitions() {
            let allow_in_terminal = crate::definitions::is_allowed_in_terminal(def);
            for raw in get_effective_bindings(def.id, platform, overrides) {
                let Some(parsed) = parse_keybinding(&raw) else {
                    continue;
                };
                let entry = DispatchEntry {
                    action_id: def.id,
                    scope: def.scope,
                    allow_in_terminal,
                    parsed: parsed.clone(),
                };
                if parsed.double_tap_modifier.is_some()
                    || matches!(parsed.key.as_str(), "Plus" | "Underscore")
                {
                    fallback_entries.push(entry);
                    continue;
                }
                let mut mask = 0u8;
                if parsed.meta || (parsed.mod_key && is_mac) {
                    mask |= MOD_META;
                }
                if parsed.control || (parsed.mod_key && !is_mac) {
                    mask |= MOD_CTRL;
                }
                if parsed.alt {
                    mask |= MOD_ALT;
                }
                if parsed.shift {
                    mask |= MOD_SHIFT;
                }
                if let Some(gpui_key) = orca_key_to_gpui_key(&parsed.key) {
                    fast_index
                        .entry((mask, gpui_key.to_owned()))
                        .or_default()
                        .push(entry.clone());
                }
                fallback_entries.push(entry);
            }
        }

        Self {
            platform,
            fast_index,
            fallback_entries,
        }
    }

    #[must_use]
    pub fn from_snapshot(snapshot: &KeybindingFileSnapshot) -> Self {
        Self::from_overrides(snapshot.platform, &snapshot.overrides)
    }

    /// Fast-path match for a GPUI `Keystroke` within a context/policy.
    #[must_use]
    pub fn match_gpui_keystroke(
        &self,
        ks: &Keystroke,
        options: KeybindingMatchOptions,
    ) -> Option<&'static str> {
        let mut mask = 0u8;
        if ks.modifiers.platform {
            mask |= MOD_META;
        }
        if ks.modifiers.control {
            mask |= MOD_CTRL;
        }
        if ks.modifiers.alt {
            mask |= MOD_ALT;
        }
        if ks.modifiers.shift {
            mask |= MOD_SHIFT;
        }
        let key_lower = ks.key.to_ascii_lowercase();
        if let Some(candidates) = self.fast_index.get(&(mask, key_lower))
            && let Some(hit) = pick_candidate(candidates, options)
        {
            return Some(hit);
        }
        let input = keystroke_to_input(ks);
        self.match_input(&input, options)
    }

    /// Full layout-aware match supporting dead keys, Option-composed chars, and AltGr guards.
    #[must_use]
    pub fn match_input(
        &self,
        input: &KeybindingInput,
        options: KeybindingMatchOptions,
    ) -> Option<&'static str> {
        let mut best: Option<&'static str> = None;
        for entry in &self.fallback_entries {
            if !entry_active(entry, options) {
                continue;
            }
            if keybinding_parsed_matches_input(&entry.parsed, input, self.platform) {
                if scope_matches_context(entry.scope, options.context) {
                    return Some(entry.action_id);
                }
                if best.is_none() && entry.scope == KeybindingScope::Global {
                    best = Some(entry.action_id);
                }
            }
        }
        best
    }

    #[must_use]
    pub fn platform(&self) -> Platform {
        self.platform
    }

    /// Measure average dispatch latency over `iterations` lookups for benchmark verification.
    #[must_use]
    pub fn benchmark_dispatch(&self, sample: &Keystroke, iterations: u32) -> Duration {
        let opts = KeybindingMatchOptions {
            context: KeybindingContext::Terminal,
            terminal_shortcut_policy: TerminalShortcutPolicy::OrcaFirst,
        };
        let start = Instant::now();
        let mut hits = 0usize;
        for _ in 0..iterations {
            if std::hint::black_box(self.match_gpui_keystroke(sample, opts)).is_some() {
                hits += 1;
            }
        }
        let elapsed = start.elapsed();
        let _ = std::hint::black_box(hits);
        if iterations == 0 {
            Duration::ZERO
        } else {
            elapsed / iterations
        }
    }
}

fn entry_active(entry: &DispatchEntry, options: KeybindingMatchOptions) -> bool {
    if options.context != KeybindingContext::Terminal {
        return true;
    }
    if options.terminal_shortcut_policy == TerminalShortcutPolicy::OrcaFirst {
        return true;
    }
    if entry.allow_in_terminal {
        return true;
    }
    crate::definitions::get_keybinding_definition(entry.action_id)
        .is_some_and(|d| is_active_in_context(d, options))
}

fn scope_matches_context(scope: KeybindingScope, ctx: KeybindingContext) -> bool {
    match ctx {
        KeybindingContext::Terminal => scope == KeybindingScope::Terminal,
        KeybindingContext::Browser => scope == KeybindingScope::Browser,
        KeybindingContext::App => matches!(scope, KeybindingScope::Global | KeybindingScope::Tabs),
    }
}

fn pick_candidate(
    candidates: &[DispatchEntry],
    options: KeybindingMatchOptions,
) -> Option<&'static str> {
    let mut global_fallback = None;
    for entry in candidates {
        if !entry_active(entry, options) {
            continue;
        }
        if scope_matches_context(entry.scope, options.context) {
            return Some(entry.action_id);
        }
        if global_fallback.is_none()
            && matches!(entry.scope, KeybindingScope::Global | KeybindingScope::Tabs)
        {
            global_fallback = Some(entry.action_id);
        }
    }
    global_fallback
}

/// Convert a GPUI `Keystroke` into an Orca `KeybindingInput` for layout-aware fallback matching.
#[must_use]
pub fn keystroke_to_input(ks: &Keystroke) -> KeybindingInput {
    KeybindingInput {
        key: ks.key.clone(),
        code: None,
        meta: ks.modifiers.platform,
        control: ks.modifiers.control,
        alt: ks.modifiers.alt,
        shift: ks.modifiers.shift,
        alt_graph: None,
        double_tap_modifier: None,
    }
}

/// GPUI global storing the active keymap snapshot, fast dispatcher, and detected keyboard layout.
pub struct KeymapState {
    pub snapshot: KeybindingFileSnapshot,
    pub dispatcher: KeybindingDispatcher,
    pub layout: KeyboardLayoutSnapshot,
    pub detected_layout: DetectedLayoutCategory,
    pub effective_option_as_alt: EffectiveMacOptionAsAlt,
}

impl Global for KeymapState {}

impl KeymapState {
    /// Initialize from the user's keybindings file (or defaults if absent), detect macOS layout,
    /// install the macOS 27 menu dead-key guard, and register GPUI key bindings.
    pub fn init(
        cx: &mut App,
        snapshot: KeybindingFileSnapshot,
        option_setting: MacOptionAsAltSetting,
    ) {
        let _ = crate::layout::install_menu_dead_key_guard();
        let layout = read_current_keyboard_layout();
        let detected_layout = detect_option_as_alt_from_snapshot(&layout);
        let effective_option_as_alt = effective_mac_option_as_alt(option_setting, detected_layout);
        let dispatcher = KeybindingDispatcher::from_snapshot(&snapshot);
        install_gpui_keymap(cx, &snapshot);
        cx.set_global(Self {
            snapshot,
            dispatcher,
            layout,
            detected_layout,
            effective_option_as_alt,
        });
    }

    pub fn reload(&mut self, snapshot: KeybindingFileSnapshot) {
        self.dispatcher = KeybindingDispatcher::from_snapshot(&snapshot);
        self.snapshot = snapshot;
    }

    #[must_use]
    pub fn option_as_alt_enabled(&self) -> bool {
        !matches!(self.effective_option_as_alt, EffectiveMacOptionAsAlt::False)
    }
}
