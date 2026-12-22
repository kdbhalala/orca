//! User keybindings file loading (`~/.orca/keybindings.json`), conflict pruning,
//! and platform-aware shortcut chip formatting.

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::path::{Path, PathBuf};

use serde_json::{Map, Value};

use crate::definitions::{
    conflict_groups, get_default_bindings, get_effective_bindings, get_keybinding_definition,
    inactive_floating_workspace_action_ids, is_digit_index_action_id, is_keybinding_action_id,
    keybinding_definitions,
};
use crate::parser::{
    is_digit_1_to_9, is_double_tap_binding, normalize_keybinding_array_for_action,
    normalize_keybinding_list_for_action, parse_keybinding, strip_jsonc,
};
use crate::types::{
    DiagnosticCode, DiagnosticSeverity, KeybindingConflict, KeybindingFileDiagnostic,
    KeybindingFileSnapshot, KeybindingOverrides, ModifierToken, ParsedKeybinding, Platform,
    ReasonCode,
};

pub const FILE_VERSION: u64 = 1;
const ROOT_KEYS: &[&str] = &[
    "$schema",
    "version",
    "keybindings",
    "platforms",
    "migrations",
];

/// Exact Electron user keybindings path: `<home>/.orca/keybindings.json`.
#[must_use]
pub fn user_keybindings_path(home: &Path) -> PathBuf {
    home.join(".orca").join("keybindings.json")
}

#[derive(Clone, Debug, Default)]
pub struct KeybindingReadOptions {
    pub default_overrides: KeybindingOverrides,
    pub fallback_overrides: KeybindingOverrides,
    pub floating_workspace_shortcuts_active: bool,
}

#[must_use]
pub fn read_keybinding_file(
    path: &Path,
    platform: Platform,
    options: &KeybindingReadOptions,
) -> KeybindingFileSnapshot {
    if !path.exists() {
        let mut snap = KeybindingFileSnapshot::empty(platform);
        snap.path = path.to_path_buf();
        snap.exists = false;
        snap.default_overrides = options.default_overrides.clone();
        snap.floating_workspace_shortcuts_active = options.floating_workspace_shortcuts_active;
        snap.overrides = resolve_overrides(
            platform,
            &options.fallback_overrides,
            &options.default_overrides,
            inactive_floating_workspace_action_ids(options.floating_workspace_shortcuts_active),
        );
        return snap;
    }

    match std::fs::read_to_string(path) {
        Ok(raw) => {
            let mut snap = parse_keybinding_str(&raw, platform, options);
            snap.path = path.to_path_buf();
            snap.exists = true;
            snap
        }
        Err(err) => {
            let mut snap = KeybindingFileSnapshot::empty(platform);
            snap.path = path.to_path_buf();
            snap.exists = true;
            snap.default_overrides = options.default_overrides.clone();
            snap.floating_workspace_shortcuts_active = options.floating_workspace_shortcuts_active;
            snap.overrides = resolve_overrides(
                platform,
                &options.fallback_overrides,
                &options.default_overrides,
                inactive_floating_workspace_action_ids(options.floating_workspace_shortcuts_active),
            );
            snap.diagnostics.push(KeybindingFileDiagnostic {
                severity: DiagnosticSeverity::Error,
                message: format!("Could not read keybindings file: {err}"),
                action_id: None,
                section: None,
                code: DiagnosticCode::ReadFailed,
                reason_code: None,
                action_ids: Vec::new(),
            });
            snap
        }
    }
}

/// Pure JSON/JSONC parser matching Electron's schema and diagnostics rules.
#[must_use]
pub fn parse_keybinding_str(
    raw: &str,
    platform: Platform,
    options: &KeybindingReadOptions,
) -> KeybindingFileSnapshot {
    let mut diagnostics = Vec::new();
    let ignored =
        inactive_floating_workspace_action_ids(options.floating_workspace_shortcuts_active);

    let json_text = match strip_jsonc(raw) {
        Ok(text) => text,
        Err(err) => {
            let mut snap = KeybindingFileSnapshot::empty(platform);
            snap.exists = true;
            snap.default_overrides = options.default_overrides.clone();
            snap.floating_workspace_shortcuts_active = options.floating_workspace_shortcuts_active;
            snap.overrides = resolve_overrides(
                platform,
                &options.fallback_overrides,
                &options.default_overrides,
                ignored,
            );
            snap.diagnostics.push(KeybindingFileDiagnostic {
                severity: DiagnosticSeverity::Error,
                message: format!("Could not read keybindings file: {err}"),
                action_id: None,
                section: None,
                code: DiagnosticCode::ReadFailed,
                reason_code: None,
                action_ids: Vec::new(),
            });
            return snap;
        }
    };

    let parsed: Value = match serde_json::from_str(&json_text) {
        Ok(v) => v,
        Err(err) => {
            let mut snap = KeybindingFileSnapshot::empty(platform);
            snap.exists = true;
            snap.default_overrides = options.default_overrides.clone();
            snap.floating_workspace_shortcuts_active = options.floating_workspace_shortcuts_active;
            snap.overrides = resolve_overrides(
                platform,
                &options.fallback_overrides,
                &options.default_overrides,
                ignored,
            );
            snap.diagnostics.push(KeybindingFileDiagnostic {
                severity: DiagnosticSeverity::Error,
                message: format!("Could not read keybindings file: {err}"),
                action_id: None,
                section: None,
                code: DiagnosticCode::ReadFailed,
                reason_code: None,
                action_ids: Vec::new(),
            });
            return snap;
        }
    };

    let Some(root) = parsed.as_object() else {
        let mut snap = KeybindingFileSnapshot::empty(platform);
        snap.exists = true;
        snap.default_overrides = options.default_overrides.clone();
        snap.floating_workspace_shortcuts_active = options.floating_workspace_shortcuts_active;
        snap.overrides = resolve_overrides(
            platform,
            &options.fallback_overrides,
            &options.default_overrides,
            ignored,
        );
        snap.diagnostics.push(KeybindingFileDiagnostic {
            severity: DiagnosticSeverity::Error,
            message: format!(
                "Could not read keybindings file: {}",
                ReasonCode::FileNotObject.message()
            ),
            action_id: None,
            section: None,
            code: DiagnosticCode::ReadFailed,
            reason_code: Some(ReasonCode::FileNotObject),
            action_ids: Vec::new(),
        });
        return snap;
    };

    let common_overrides = match root.get("keybindings") {
        None => parse_binding_section_obj(root, "root", &mut diagnostics, true),
        Some(v) => parse_binding_section_value(v, "keybindings", &mut diagnostics),
    };
    let platform_overrides = parse_platform_overrides(root, &mut diagnostics);

    let mut merged = options.fallback_overrides.clone();
    for (k, v) in &common_overrides {
        merged.insert(k.clone(), v.clone());
    }
    if let Some(active) = platform_overrides.get(&platform) {
        for (k, v) in active {
            merged.insert(k.clone(), v.clone());
        }
    }

    let resolved = resolve_overrides(platform, &merged, &options.default_overrides, ignored);
    let overrides = remove_conflicting_overrides(platform, resolved, &mut diagnostics, ignored);

    KeybindingFileSnapshot {
        path: PathBuf::new(),
        platform,
        exists: true,
        overrides,
        default_overrides: options.default_overrides.clone(),
        common_overrides,
        platform_overrides,
        diagnostics,
        floating_workspace_shortcuts_active: options.floating_workspace_shortcuts_active,
        generation: 0,
    }
}

fn resolve_overrides(
    _platform: Platform,
    merged: &KeybindingOverrides,
    defaults: &KeybindingOverrides,
    ignored: &[&str],
) -> KeybindingOverrides {
    let mut out = defaults.clone();
    for (k, v) in merged {
        out.insert(k.clone(), v.clone());
    }
    for action_id in ignored {
        out.remove(*action_id);
    }
    out
}

fn parse_binding_section_value(
    value: &Value,
    section: &str,
    diagnostics: &mut Vec<KeybindingFileDiagnostic>,
) -> KeybindingOverrides {
    let Some(obj) = value.as_object() else {
        diagnostics.push(KeybindingFileDiagnostic {
            severity: DiagnosticSeverity::Error,
            message: format!("{section} must be an object."),
            action_id: None,
            section: Some(section.to_owned()),
            code: DiagnosticCode::SectionNotObject,
            reason_code: None,
            action_ids: Vec::new(),
        });
        return KeybindingOverrides::new();
    };
    parse_binding_section_obj(obj, section, diagnostics, false)
}

fn parse_binding_section_obj(
    obj: &Map<String, Value>,
    section: &str,
    diagnostics: &mut Vec<KeybindingFileDiagnostic>,
    skip_root_keys: bool,
) -> KeybindingOverrides {
    let mut out = KeybindingOverrides::new();
    for (action_id, raw_binding) in obj {
        if skip_root_keys && ROOT_KEYS.contains(&action_id.as_str()) {
            continue;
        }
        if !is_keybinding_action_id(action_id) {
            diagnostics.push(KeybindingFileDiagnostic {
                severity: DiagnosticSeverity::Warning,
                message: format!("Unknown keybinding action \"{action_id}\" was ignored."),
                action_id: Some(action_id.clone()),
                section: Some(section.to_owned()),
                code: DiagnosticCode::UnknownAction,
                reason_code: None,
                action_ids: Vec::new(),
            });
            continue;
        }
        match normalize_binding_value(action_id, raw_binding) {
            Ok(list) => {
                out.insert(action_id.clone(), list);
            }
            Err(reason_code) => {
                diagnostics.push(KeybindingFileDiagnostic {
                    severity: DiagnosticSeverity::Error,
                    message: format!(
                        "Shortcut for \"{action_id}\" was ignored: {}",
                        reason_code.message()
                    ),
                    action_id: Some(action_id.clone()),
                    section: Some(section.to_owned()),
                    code: DiagnosticCode::ShortcutIgnored,
                    reason_code: Some(reason_code),
                    action_ids: Vec::new(),
                });
            }
        }
    }
    out
}

fn normalize_binding_value(action_id: &str, value: &Value) -> Result<Vec<String>, ReasonCode> {
    match value {
        Value::Null | Value::Bool(false) => Ok(Vec::new()),
        Value::String(s) => normalize_keybinding_list_for_action(action_id, s),
        Value::Array(items) => {
            let mut strings = Vec::with_capacity(items.len());
            for item in items {
                let Some(s) = item.as_str() else {
                    return Err(ReasonCode::InvalidBindingValue);
                };
                strings.push(s.to_owned());
            }
            normalize_keybinding_array_for_action(action_id, &strings)
        }
        _ => Err(ReasonCode::InvalidBindingValue),
    }
}

fn parse_platform_overrides(
    root: &Map<String, Value>,
    diagnostics: &mut Vec<KeybindingFileDiagnostic>,
) -> BTreeMap<Platform, KeybindingOverrides> {
    let Some(raw_platforms) = root.get("platforms") else {
        return BTreeMap::new();
    };
    let Some(obj) = raw_platforms.as_object() else {
        diagnostics.push(KeybindingFileDiagnostic {
            severity: DiagnosticSeverity::Error,
            message: "platforms must be an object with darwin, linux, or win32 sections."
                .to_owned(),
            action_id: None,
            section: Some("platforms".to_owned()),
            code: DiagnosticCode::PlatformsNotObject,
            reason_code: None,
            action_ids: Vec::new(),
        });
        return BTreeMap::new();
    };
    let mut out = BTreeMap::new();
    for (name, val) in obj {
        let Some(plat) = Platform::from_name(name) else {
            diagnostics.push(KeybindingFileDiagnostic {
                severity: DiagnosticSeverity::Warning,
                message: format!("Unknown platform \"{name}\" was ignored."),
                action_id: None,
                section: Some(format!("platforms.{name}")),
                code: DiagnosticCode::UnknownPlatform,
                reason_code: None,
                action_ids: Vec::new(),
            });
            continue;
        };
        let section = format!("platforms.{name}");
        let overrides = parse_binding_section_value(val, &section, diagnostics);
        out.insert(plat, overrides);
    }
    out
}

#[must_use]
pub fn is_shift_agnostic_key_token(key: &str) -> bool {
    matches!(key, "Plus" | "Underscore")
}

#[must_use]
pub fn platform_modifiers(
    parsed: &ParsedKeybinding,
    platform: Platform,
) -> (bool, bool, bool, bool) {
    let is_mac = platform.is_mac();
    (
        parsed.meta || (parsed.mod_key && is_mac),
        parsed.control || (parsed.mod_key && !is_mac),
        parsed.alt,
        parsed.shift,
    )
}

#[must_use]
pub fn conflict_identity_for_parsed(parsed: &ParsedKeybinding, platform: Platform) -> String {
    if let Some(dt) = parsed.double_tap_modifier {
        let m = match dt {
            ModifierToken::Mod => {
                if platform.is_mac() {
                    "meta"
                } else {
                    "control"
                }
            }
            ModifierToken::Cmd => "meta",
            ModifierToken::Ctrl => "control",
            ModifierToken::Alt => "alt",
            ModifierToken::Shift => "shift",
        };
        return format!("DoubleTap:{m}");
    }
    let (meta, ctrl, alt, shift) = platform_modifiers(parsed, platform);
    format!(
        "{}+{}+{}+{}+{}",
        if meta { "Meta" } else { "" },
        if ctrl { "Control" } else { "" },
        if alt { "Alt" } else { "" },
        if shift && !is_shift_agnostic_key_token(&parsed.key) {
            "Shift"
        } else {
            ""
        },
        parsed.key
    )
}

#[must_use]
pub fn conflict_identities(action_id: &str, binding: &str, platform: Platform) -> Vec<String> {
    let Some(parsed) = parse_keybinding(binding) else {
        return vec![binding.to_owned()];
    };
    if !is_digit_index_action_id(action_id)
        || parsed.double_tap_modifier.is_some()
        || !is_digit_1_to_9(&parsed.key)
    {
        return vec![conflict_identity_for_parsed(&parsed, platform)];
    }
    (1..=9)
        .map(|d| {
            let mut p = parsed.clone();
            p.key = d.to_string();
            conflict_identity_for_parsed(&p, platform)
        })
        .collect()
}

#[must_use]
pub fn find_conflicts(
    platform: Platform,
    overrides: &KeybindingOverrides,
    ignored_action_ids: &[&str],
) -> Vec<KeybindingConflict> {
    let ignored: HashSet<&str> = ignored_action_ids.iter().copied().collect();
    let customized: HashSet<&str> = overrides
        .keys()
        .map(String::as_str)
        .filter(|id| is_keybinding_action_id(id) && !ignored.contains(id))
        .collect();
    let mut owners: HashMap<String, (String, BTreeSet<String>)> = HashMap::new();

    for def in keybinding_definitions() {
        if ignored.contains(def.id) {
            continue;
        }
        let bindings = get_effective_bindings(def.id, platform, overrides);
        let groups = conflict_groups(def);
        for binding in bindings {
            let identities = conflict_identities(def.id, &binding, platform);
            for group in &groups {
                for identity in &identities {
                    let key = format!("{}\0{identity}", group.as_str());
                    let entry = owners
                        .entry(key)
                        .or_insert_with(|| (binding.clone(), BTreeSet::new()));
                    entry.1.insert(def.id.to_owned());
                }
            }
        }
    }

    let mut seen = HashSet::new();
    let mut result = Vec::new();
    for (binding, action_ids) in owners.into_values() {
        if action_ids.len() < 2 {
            continue;
        }
        if !action_ids.iter().any(|id| customized.contains(id.as_str())) {
            continue;
        }
        let filtered: Vec<String> = action_ids
            .iter()
            .filter(|id| {
                let Some(def) = get_keybinding_definition(id) else {
                    return true;
                };
                if !def.implicit_default_yields {
                    return true;
                }
                let own_defaults = get_default_bindings(id, platform);
                let matches_own = own_defaults.iter().any(|d| d == &binding);
                if !matches_own {
                    return true;
                }
                !action_ids.iter().all(|other| {
                    other == *id || get_default_bindings(other, platform).contains(&binding)
                })
            })
            .cloned()
            .collect();
        if filtered.len() < 2 {
            continue;
        }
        let dedup_key = format!("{binding}\0{}", filtered.join("\0"));
        if seen.insert(dedup_key) {
            result.push(KeybindingConflict {
                binding,
                action_ids: filtered,
            });
        }
    }
    result
}

fn remove_conflicting_overrides(
    platform: Platform,
    mut overrides: KeybindingOverrides,
    diagnostics: &mut Vec<KeybindingFileDiagnostic>,
    ignored: &[&str],
) -> KeybindingOverrides {
    for _ in 0..20 {
        let conflicts = find_conflicts(platform, &overrides, ignored);
        let mut conflicting = BTreeSet::new();
        for c in conflicts {
            for id in c.action_ids {
                if overrides.contains_key(&id) {
                    conflicting.insert(id);
                }
            }
        }
        if conflicting.is_empty() {
            return overrides;
        }
        let mut names = Vec::new();
        let mut ids = Vec::new();
        for id in conflicting {
            overrides.remove(&id);
            let title = get_keybinding_definition(&id)
                .map(|d| d.title)
                .unwrap_or(id.as_str());
            names.push(title.to_owned());
            ids.push(id);
        }
        diagnostics.push(KeybindingFileDiagnostic {
            severity: DiagnosticSeverity::Error,
            message: format!(
                "Conflicting custom shortcuts were ignored: {}.",
                names.join(", ")
            ),
            action_id: None,
            section: None,
            code: DiagnosticCode::ConflictingOverrides,
            reason_code: None,
            action_ids: ids,
        });
    }
    overrides
}

/// Format a shortcut into display chips (`["⌘", "⇧", "P"]` on macOS, `["Ctrl", "Shift", "P"]` on Linux/Windows).
#[must_use]
pub fn format_keybinding(binding: &str, platform: Platform) -> Vec<String> {
    let Some(parsed) = parse_keybinding(binding) else {
        return vec![binding.to_owned()];
    };
    let is_mac = platform.is_mac();
    if let Some(dt) = parsed.double_tap_modifier {
        let glyph = format_modifier_glyph(dt, platform);
        return vec![glyph.to_owned(), glyph.to_owned()];
    }
    let mut parts = Vec::with_capacity(5);
    if parsed.mod_key {
        parts.push(if is_mac { "⌘" } else { "Ctrl" }.to_owned());
    }
    if parsed.meta {
        parts.push(format_meta_key(platform).to_owned());
    }
    if parsed.control {
        parts.push(if is_mac { "⌃" } else { "Ctrl" }.to_owned());
    }
    if parsed.alt {
        parts.push(if is_mac { "⌥" } else { "Alt" }.to_owned());
    }
    if parsed.shift {
        parts.push(if is_mac { "⇧" } else { "Shift" }.to_owned());
    }
    parts.push(format_key_token(&parsed.key, is_mac).to_owned());
    parts
}

#[must_use]
pub fn format_keybinding_list(bindings: &[String], platform: Platform) -> String {
    if bindings.is_empty() {
        return "Unassigned".to_owned();
    }
    bindings
        .iter()
        .map(|b| {
            let sep = if is_double_tap_binding(b) {
                " "
            } else if platform.is_mac() {
                ""
            } else {
                "+"
            };
            format_keybinding(b, platform).join(sep)
        })
        .collect::<Vec<_>>()
        .join(", ")
}

fn format_meta_key(platform: Platform) -> &'static str {
    match platform {
        Platform::Darwin => "⌘",
        Platform::Win32 => "Win",
        Platform::Linux => "Super",
    }
}

fn format_modifier_glyph(modifier: ModifierToken, platform: Platform) -> &'static str {
    let is_mac = platform.is_mac();
    match modifier {
        ModifierToken::Mod => {
            if is_mac {
                "⌘"
            } else {
                "Ctrl"
            }
        }
        ModifierToken::Cmd => format_meta_key(platform),
        ModifierToken::Ctrl => {
            if is_mac {
                "⌃"
            } else {
                "Ctrl"
            }
        }
        ModifierToken::Alt => {
            if is_mac {
                "⌥"
            } else {
                "Alt"
            }
        }
        ModifierToken::Shift => {
            if is_mac {
                "⇧"
            } else {
                "Shift"
            }
        }
    }
}

fn format_key_token(token: &str, is_mac: bool) -> &str {
    match token {
        "BracketLeft" => "[",
        "BracketRight" => "]",
        "Minus" => "-",
        "Underscore" => "_",
        "Equal" => "=",
        "Plus" => "+",
        "ArrowLeft" => "←",
        "ArrowRight" => "→",
        "ArrowUp" => "↑",
        "ArrowDown" => "↓",
        "NumpadAdd" => "Numpad +",
        "NumpadSubtract" => "Numpad -",
        "Comma" => ",",
        "Period" => ".",
        "Slash" => "/",
        "Backslash" => "\\",
        "Semicolon" => ";",
        "Quote" => "'",
        "Backquote" => "`",
        "Escape" => "Esc",
        "Backspace" if is_mac => "⌫",
        other => other,
    }
}
