//! Keyboard layout detection, physical/logical key matching across international
//! layouts (US International, German QWERTZ, French AZERTY), and the macOS 27
//! `NSMenu performKeyEquivalent:` dead-key guard.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

use crate::parser::{is_digit_1_to_9, normalize_key_token, parse_keybinding};
use crate::types::{KeybindingInput, ParsedKeybinding, Platform};

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct KeyCharacters {
    pub unmodified: Option<String>,
    pub shifted: Option<String>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct KeyboardLayoutSnapshot {
    pub input_source_id: Option<String>,
    pub layout_source_id: Option<String>,
    pub key_characters: BTreeMap<String, KeyCharacters>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DetectedLayoutCategory {
    Us,
    NonUs,
    Unknown,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum InputSourceOverride {
    Meta,
    Compose,
    Unknown,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum MacOptionAsAltSetting {
    #[default]
    Auto,
    True,
    False,
    Left,
    Right,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum EffectiveMacOptionAsAlt {
    True,
    False,
    Left,
    Right,
}

const META_INPUT_SOURCE_IDS: &[&str] = &["com.apple.keylayout.us", "com.apple.keylayout.abc"];

const US_FINGERPRINT: &[(&str, &str)] = &[
    ("KeyQ", "q"),
    ("KeyW", "w"),
    ("KeyA", "a"),
    ("KeyZ", "z"),
    ("Semicolon", ";"),
    ("Quote", "'"),
    ("Backquote", "`"),
    ("BracketLeft", "["),
    ("BracketRight", "]"),
];

const MODIFIER_KEYS: &[&str] = &[
    "Alt",
    "AltGraph",
    "Control",
    "Meta",
    "Shift",
    "OS",
    "Fn",
    "FnLock",
    "Hyper",
    "Super",
    "Symbol",
    "SymbolLock",
];

const PUNCTUATION_TOKENS: &[&str] = &[
    "BracketLeft",
    "BracketRight",
    "Minus",
    "Underscore",
    "Equal",
    "Plus",
    "Comma",
    "Period",
    "Slash",
    "Backslash",
    "Semicolon",
    "Quote",
    "Backquote",
];

#[must_use]
pub fn classify_input_source_id(id: Option<&str>) -> InputSourceOverride {
    let Some(id) = id else {
        return InputSourceOverride::Unknown;
    };
    let lower = id.to_ascii_lowercase();
    if META_INPUT_SOURCE_IDS.contains(&lower.as_str()) {
        InputSourceOverride::Meta
    } else {
        InputSourceOverride::Compose
    }
}

#[must_use]
pub fn detect_option_as_alt_from_snapshot(
    snapshot: &KeyboardLayoutSnapshot,
) -> DetectedLayoutCategory {
    let id_override = classify_input_source_id(
        snapshot
            .input_source_id
            .as_deref()
            .or(snapshot.layout_source_id.as_deref()),
    );
    match id_override {
        InputSourceOverride::Compose => return DetectedLayoutCategory::NonUs,
        InputSourceOverride::Meta => {
            if snapshot.key_characters.is_empty() {
                return DetectedLayoutCategory::Us;
            }
        }
        InputSourceOverride::Unknown => {}
    }

    if snapshot.key_characters.is_empty() {
        return DetectedLayoutCategory::Unknown;
    }
    for &(code, expected) in US_FINGERPRINT {
        let Some(actual) = snapshot
            .key_characters
            .get(code)
            .and_then(|k| k.unmodified.as_deref())
        else {
            return DetectedLayoutCategory::Unknown;
        };
        if actual != expected {
            return DetectedLayoutCategory::NonUs;
        }
    }
    DetectedLayoutCategory::Us
}

#[must_use]
pub fn effective_mac_option_as_alt(
    setting: MacOptionAsAltSetting,
    detected: DetectedLayoutCategory,
) -> EffectiveMacOptionAsAlt {
    match setting {
        MacOptionAsAltSetting::Auto => {
            if detected == DetectedLayoutCategory::Us {
                EffectiveMacOptionAsAlt::True
            } else {
                EffectiveMacOptionAsAlt::False
            }
        }
        MacOptionAsAltSetting::True => EffectiveMacOptionAsAlt::True,
        MacOptionAsAltSetting::False => EffectiveMacOptionAsAlt::False,
        MacOptionAsAltSetting::Left => EffectiveMacOptionAsAlt::Left,
        MacOptionAsAltSetting::Right => EffectiveMacOptionAsAlt::Right,
    }
}

/// Normalize a layout base character (single printable codepoint, rejecting dead keys / control chars).
#[must_use]
pub fn normalize_layout_base_character(value: Option<&str>) -> Option<String> {
    let raw = value?;
    let mut chars = raw.chars();
    let ch = chars.next()?;
    if chars.next().is_some() || (ch as u32) < 0x20 {
        return None;
    }
    Some(ch.to_lowercase().collect())
}

#[must_use]
pub fn is_punctuation_key_token(token: &str) -> bool {
    PUNCTUATION_TOKENS.contains(&token)
}

#[must_use]
pub fn is_modifier_key_name(key: &str) -> bool {
    MODIFIER_KEYS.contains(&key)
}

#[must_use]
pub fn logical_key_token_from_input(input: &KeybindingInput) -> Option<&'static str> {
    if is_modifier_key_name(&input.key) {
        return None;
    }
    if let Some(tok) = normalize_key_token(&input.key) {
        return Some(tok);
    }
    if input.shift {
        return match input.key.as_str() {
            "<" => Some("Comma"),
            ">" => Some("Period"),
            "?" => Some("Slash"),
            "|" => Some("Backslash"),
            ":" => Some("Semicolon"),
            "\"" => Some("Quote"),
            "~" => Some("Backquote"),
            _ => None,
        };
    }
    None
}

#[must_use]
pub fn physical_code_key_token_from_input(input: &KeybindingInput) -> Option<&'static str> {
    let code = input.code.as_deref()?;
    if let Some(rest) = code.strip_prefix("Key")
        && rest.len() == 1
    {
        return normalize_key_token(rest);
    }
    if let Some(rest) = code.strip_prefix("Digit")
        && rest.len() == 1
    {
        return normalize_key_token(rest);
    }
    normalize_key_token(code)
}

#[must_use]
pub fn numpad_code_key_token(input: &KeybindingInput) -> Option<&'static str> {
    match input.code.as_deref() {
        Some("NumpadAdd") => Some("NumpadAdd"),
        Some("NumpadSubtract") => Some("NumpadSubtract"),
        _ => None,
    }
}

fn is_latin_shortcut_key(key: &str) -> bool {
    let mut chars = key.chars();
    let Some(ch) = chars.next() else {
        return false;
    };
    if chars.next().is_some() {
        return false;
    }
    ch.is_ascii_alphanumeric()
}

fn is_windows_linux_shortcut_chord(input: &KeybindingInput) -> bool {
    // AltGr surfaces as Ctrl+Alt on Windows/Linux; treat it as text, not a chord.
    !(input.control && input.alt) && (input.control || input.alt || input.meta)
}

#[must_use]
pub fn can_fall_back_to_physical_code(input: &KeybindingInput, platform: Platform) -> bool {
    if matches!(input.key.as_str(), "" | "Dead" | "Unidentified") {
        return true;
    }
    // Non-Latin logical letters break Ctrl/Meta/Alt shortcuts on Windows/Linux (#6274).
    if !platform.is_mac()
        && is_windows_linux_shortcut_chord(input)
        && logical_key_token_from_input(input).is_none()
        && !is_modifier_key_name(&input.key)
        && !is_latin_shortcut_key(&input.key)
    {
        return true;
    }
    // IME-marked text reports Process; modifier chords still need physical matching (#28159).
    if input.key == "Process" {
        if platform.is_mac() {
            return input.control || input.meta;
        }
        return is_windows_linux_shortcut_chord(input);
    }
    // macOS Cmd/Ctrl+Shift+digit reports the shifted symbol (e.g. `@` for Shift+2).
    platform.is_mac()
        && input.shift
        && (input.meta || input.control)
        && input.code.as_deref().is_some_and(|c| {
            c.len() == 6 && c.starts_with("Digit") && c.as_bytes()[5].is_ascii_digit()
        })
        && logical_key_token_from_input(input).is_none()
}

fn should_use_mac_option_physical_fallback(
    parsed: &ParsedKeybinding,
    input: &KeybindingInput,
    platform: Platform,
) -> bool {
    platform.is_mac() && parsed.alt && input.alt && logical_key_token_from_input(input).is_none()
}

fn should_use_mac_option_composed_capture_fallback(
    input: &KeybindingInput,
    platform: Platform,
) -> bool {
    if !platform.is_mac() || !input.alt || is_modifier_key_name(&input.key) {
        return false;
    }
    physical_code_key_token_from_input(input).is_some_and(|tok| {
        (tok.len() == 1 && tok.as_bytes()[0].is_ascii_alphanumeric())
            || is_punctuation_key_token(tok)
    })
}

fn should_use_semantic_punctuation(
    parsed: &ParsedKeybinding,
    input: &KeybindingInput,
    platform: Platform,
) -> bool {
    if !platform.is_mac()
        && (parsed.mod_key || parsed.control)
        && parsed.alt
        && input.control
        && input.alt
        && !input.meta
    {
        if input.alt_graph == Some(true) {
            return false;
        }
        let physical =
            physical_code_key_token_from_input(input).filter(|t| is_punctuation_key_token(t));
        let semantic = logical_key_token_from_input(input).filter(|t| is_punctuation_key_token(t));
        if physical.is_none() || (input.alt_graph.is_none() && physical != semantic) {
            return false;
        }
    }
    true
}

fn modifier_state_matches(
    parsed: &ParsedKeybinding,
    input: &KeybindingInput,
    platform: Platform,
) -> bool {
    let is_mac = platform.is_mac();
    let exp_meta = parsed.meta || (parsed.mod_key && is_mac);
    let exp_ctrl = parsed.control || (parsed.mod_key && !is_mac);
    let shift_agnostic = matches!(parsed.key.as_str(), "Plus" | "Underscore");
    input.meta == exp_meta
        && input.control == exp_ctrl
        && input.alt == parsed.alt
        && (shift_agnostic || input.shift == parsed.shift)
}

fn key_matches(
    parsed_key: &str,
    input: &KeybindingInput,
    parsed: &ParsedKeybinding,
    platform: Platform,
) -> bool {
    if parsed_key.len() == 1 && parsed_key.as_bytes()[0].is_ascii_uppercase() {
        if let Some(logical) = logical_key_token_from_input(input)
            && logical.len() == 1
            && logical.as_bytes()[0].is_ascii_uppercase()
        {
            return logical == parsed_key;
        }
        let allow_phys = can_fall_back_to_physical_code(input, platform)
            || should_use_mac_option_physical_fallback(parsed, input, platform);
        return allow_phys
            && input.code.as_deref().is_some_and(|c| {
                c.len() == 4 && c.starts_with("Key") && c[3..].eq_ignore_ascii_case(parsed_key)
            });
    }
    if parsed_key.len() == 1 && parsed_key.as_bytes()[0].is_ascii_digit() {
        if let Some(logical) = logical_key_token_from_input(input)
            && logical.len() == 1
            && logical.as_bytes()[0].is_ascii_digit()
        {
            return logical == parsed_key;
        }
        let mac_opt_digit = logical_key_token_from_input(input).is_none()
            && should_use_mac_option_composed_capture_fallback(input, platform);
        return (can_fall_back_to_physical_code(input, platform) || mac_opt_digit)
            && input
                .code
                .as_deref()
                .is_some_and(|c| c.len() == 6 && c.starts_with("Digit") && &c[5..] == parsed_key);
    }
    if parsed_key == "NumpadAdd" || parsed_key == "NumpadSubtract" {
        return numpad_code_key_token(input) == Some(parsed_key)
            || logical_key_token_from_input(input) == Some(parsed_key);
    }
    if is_punctuation_key_token(parsed_key) {
        if let Some(semantic) =
            logical_key_token_from_input(input).filter(|t| is_punctuation_key_token(t))
        {
            if !should_use_semantic_punctuation(parsed, input, platform) {
                return false;
            }
            return semantic == parsed_key;
        }
        let allow_phys = can_fall_back_to_physical_code(input, platform)
            || should_use_mac_option_physical_fallback(parsed, input, platform);
        return allow_phys
            && physical_code_key_token_from_input(input).filter(|t| is_punctuation_key_token(t))
                == Some(parsed_key);
    }
    if let Some(logical) = logical_key_token_from_input(input) {
        return logical == parsed_key;
    }
    can_fall_back_to_physical_code(input, platform)
        && physical_code_key_token_from_input(input) == Some(parsed_key)
}

/// Match a parsed or raw Orca binding against a key event, honoring international layouts & dead keys.
#[must_use]
pub fn keybinding_matches_input(
    binding: &str,
    input: &KeybindingInput,
    platform: Platform,
) -> bool {
    let Some(parsed) = parse_keybinding(binding) else {
        return false;
    };
    keybinding_parsed_matches_input(&parsed, input, platform)
}

#[must_use]
pub fn keybinding_parsed_matches_input(
    parsed: &ParsedKeybinding,
    input: &KeybindingInput,
    platform: Platform,
) -> bool {
    if let Some(dt) = parsed.double_tap_modifier {
        return input.double_tap_modifier == Some(dt);
    }
    if input.double_tap_modifier.is_some() {
        return false;
    }
    if !modifier_state_matches(parsed, input, platform) {
        return false;
    }
    key_matches(&parsed.key, input, parsed, platform)
}

/// Extract digit 1–9 from a key input (layout-aware with physical fallback).
#[must_use]
pub fn digit_from_input(input: &KeybindingInput, platform: Platform) -> Option<u8> {
    for d in 1u8..=9 {
        let s = d.to_string();
        let parsed = ParsedKeybinding {
            key: s,
            ..Default::default()
        };
        if key_matches(&parsed.key, input, &parsed, platform) && is_digit_1_to_9(&parsed.key) {
            return Some(d);
        }
    }
    None
}

/// Detect the current OS keyboard layout snapshot.
/// On macOS, queries Carbon Text Input Sources (same logic as `native/keyboard-layout-macos/main.swift`).
#[must_use]
pub fn read_current_keyboard_layout() -> KeyboardLayoutSnapshot {
    #[cfg(target_os = "macos")]
    {
        crate::layout_macos::read_keyboard_layout_snapshot().unwrap_or_default()
    }
    #[cfg(not(target_os = "macos"))]
    {
        KeyboardLayoutSnapshot::default()
    }
}

/// Install the macOS 27 `-[NSMenu performKeyEquivalent:]` dead-key guard (port of `native/macos-menu-dead-key`).
/// Returns `true` on macOS < 27, non-macOS, or when installed successfully.
#[must_use]
pub fn install_menu_dead_key_guard() -> bool {
    #[cfg(target_os = "macos")]
    {
        crate::layout_macos::install_menu_dead_key_guard()
    }
    #[cfg(not(target_os = "macos"))]
    {
        true
    }
}
