//! Orca keybindings parser, GPUI keymap & native menus, keyboard layout detection,
//! and macOS dead-key guard.

pub mod definitions;
pub mod file;
pub mod gpui_keymap;
pub mod layout;
#[cfg(target_os = "macos")]
mod layout_macos;
pub mod menu;
pub mod parser;
pub mod types;

pub use definitions::{
    DIGIT_INDEX_ACTION_IDS, TUI_AGENTS, all_action_ids, get_default_bindings,
    get_effective_bindings, get_keybinding_definition, is_allowed_in_terminal,
    is_digit_index_action_id, is_keybinding_action_id, is_plugin_keybinding_action_id,
    keybinding_definitions,
};
pub use file::{
    FILE_VERSION, KeybindingReadOptions, find_conflicts, format_keybinding, format_keybinding_list,
    parse_keybinding_str, read_keybinding_file, user_keybindings_path,
};
pub use gpui_keymap::{
    KeybindingDispatcher, KeymapState, action_for_id, binding_to_gpui_keystroke,
    build_gpui_bindings, install_gpui_keymap, keystroke_to_input,
};
pub use layout::{
    DetectedLayoutCategory, EffectiveMacOptionAsAlt, InputSourceOverride, KeyCharacters,
    KeyboardLayoutSnapshot, MacOptionAsAltSetting, classify_input_source_id,
    detect_option_as_alt_from_snapshot, digit_from_input, effective_mac_option_as_alt,
    install_menu_dead_key_guard, keybinding_matches_input, keybinding_parsed_matches_input,
    normalize_layout_base_character, read_current_keyboard_layout,
};
pub use menu::{
    AppMenuConfig, AppearanceMenuState, DEFAULT_MENU_REBUILD_THROTTLE, MenuRebuildScheduler,
    WindowMenuItemState, WindowMenuState, apply_app_menus, build_app_menus,
};
pub use parser::{
    UTF8_BOM, canonicalize_digit_index_binding, canonicalize_parsed, is_double_tap_binding,
    normalize_keybinding_array_for_action, normalize_keybinding_list_for_action,
    normalize_keybinding_with_options, parse_keybinding, strip_jsonc, strip_utf8_bom,
};
pub use types::{
    DiagnosticCode, DiagnosticSeverity, KeybindingConflict, KeybindingContext,
    KeybindingDefinition, KeybindingFileDiagnostic, KeybindingFileSnapshot, KeybindingInput,
    KeybindingMatchOptions, KeybindingOverrides, KeybindingScope, KeymapError, ModifierToken,
    NormalizeKeybindingOptions, ParsedKeybinding, Platform, PlatformBindings, ReasonCode,
    TerminalShortcutPolicy,
};
