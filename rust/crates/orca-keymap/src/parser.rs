//! JSONC stripping, UTF-8 BOM tolerance, and keybinding chord parsing/normalization.
//! Port of `src/shared/keybindings/parser.ts` and `normalization.ts`.

use crate::definitions::{get_keybinding_definition, is_digit_index_action_id};
use crate::types::{
    KeybindingDefinition, KeymapError, ModifierToken, NormalizeKeybindingOptions, ParsedKeybinding,
    ReasonCode,
};

pub const UTF8_BOM: char = '\u{FEFF}';

/// Strip a leading UTF-8 BOM if present (editors on Windows commonly emit one).
#[must_use]
pub fn strip_utf8_bom(input: &str) -> &str {
    input.strip_prefix(UTF8_BOM).unwrap_or(input)
}

/// Convert JSONC (UTF-8 BOM, `//` line comments, `/* */` block comments, trailing commas)
/// into strict JSON accepted by `serde_json`. Never panics on malformed input.
pub fn strip_jsonc(input: &str) -> Result<String, KeymapError> {
    let src = strip_utf8_bom(input);
    let bytes = src.as_bytes();
    let mut out = String::with_capacity(src.len());
    let mut i = 0usize;
    let mut line = 1usize;
    let mut col = 1usize;
    let mut in_string = false;
    let mut escaped = false;

    while i < bytes.len() {
        let b = bytes[i];
        if in_string {
            let ch = next_char(src, i);
            out.push(ch);
            if escaped {
                escaped = false;
            } else if ch == '\\' {
                escaped = true;
            } else if ch == '"' {
                in_string = false;
            }
            if ch == '\n' {
                line += 1;
                col = 1;
            } else {
                col += 1;
            }
            i += ch.len_utf8();
            continue;
        }

        if b == b'"' {
            in_string = true;
            out.push('"');
            i += 1;
            col += 1;
            continue;
        }

        if b == b'/' && i + 1 < bytes.len() && bytes[i + 1] == b'/' {
            i += 2;
            col += 2;
            while i < bytes.len() && bytes[i] != b'\n' {
                let ch = next_char(src, i);
                i += ch.len_utf8();
                col += 1;
            }
            continue;
        }

        if b == b'/' && i + 1 < bytes.len() && bytes[i + 1] == b'*' {
            let start_line = line;
            let start_col = col;
            i += 2;
            col += 2;
            let mut closed = false;
            while i < bytes.len() {
                if bytes[i] == b'*' && i + 1 < bytes.len() && bytes[i + 1] == b'/' {
                    i += 2;
                    col += 2;
                    closed = true;
                    break;
                }
                let ch = next_char(src, i);
                if ch == '\n' {
                    out.push('\n');
                    line += 1;
                    col = 1;
                } else {
                    col += 1;
                }
                i += ch.len_utf8();
            }
            if !closed {
                return Err(KeymapError::JsoncSyntax {
                    line: start_line,
                    column: start_col,
                    message: "unterminated block comment".to_owned(),
                });
            }
            continue;
        }

        let ch = next_char(src, i);
        out.push(ch);
        if ch == '\n' {
            line += 1;
            col = 1;
        } else {
            col += 1;
        }
        i += ch.len_utf8();
    }

    if in_string {
        return Err(KeymapError::JsoncSyntax {
            line,
            column: col,
            message: "unterminated string literal".to_owned(),
        });
    }

    Ok(strip_trailing_commas(&out))
}

fn next_char(src: &str, byte_idx: usize) -> char {
    src[byte_idx..].chars().next().unwrap_or('\0')
}

fn strip_trailing_commas(input: &str) -> String {
    let bytes = input.as_bytes();
    let mut out = String::with_capacity(input.len());
    let mut i = 0usize;
    let mut in_string = false;
    let mut escaped = false;

    while i < bytes.len() {
        let ch = next_char(input, i);
        if in_string {
            out.push(ch);
            if escaped {
                escaped = false;
            } else if ch == '\\' {
                escaped = true;
            } else if ch == '"' {
                in_string = false;
            }
            i += ch.len_utf8();
            continue;
        }
        if ch == '"' {
            in_string = true;
            out.push(ch);
            i += 1;
            continue;
        }
        if ch == ',' {
            let mut look = i + 1;
            while look < bytes.len() && bytes[look].is_ascii_whitespace() {
                look += 1;
            }
            if look < bytes.len() && (bytes[look] == b'}' || bytes[look] == b']') {
                i += 1;
                continue;
            }
        }
        out.push(ch);
        i += ch.len_utf8();
    }
    out
}

#[must_use]
pub fn is_digit_1_to_9(s: &str) -> bool {
    s.len() == 1 && matches!(s.as_bytes()[0], b'1'..=b'9')
}

#[must_use]
pub fn is_function_key_token(key: &str) -> bool {
    let Some(rest) = key.strip_prefix('F') else {
        return false;
    };
    if rest.is_empty() || !rest.bytes().all(|b| b.is_ascii_digit()) {
        return false;
    }
    rest.parse::<u8>().is_ok_and(|n| (1..=24).contains(&n))
}

#[must_use]
pub fn normalize_key_token(token: &str) -> Option<&'static str> {
    if token == " " {
        return Some("Space");
    }
    let trimmed = token.trim();
    if trimmed.is_empty() {
        return None;
    }
    let upper = trimmed.to_ascii_uppercase();
    if upper.len() == 1 {
        let b = upper.as_bytes()[0];
        if b.is_ascii_uppercase() {
            return Some(ASCII_LETTERS[(b - b'A') as usize]);
        }
        if b.is_ascii_digit() {
            return Some(ASCII_DIGITS[(b - b'0') as usize]);
        }
    }
    if let Some(fkey) = function_key_static(&upper) {
        return Some(fkey);
    }
    match upper.as_str() {
        "[" | "{" | "BRACKETLEFT" => Some("BracketLeft"),
        "]" | "}" | "BRACKETRIGHT" => Some("BracketRight"),
        "-" | "MINUS" => Some("Minus"),
        "_" | "UNDERSCORE" => Some("Underscore"),
        "=" | "EQUAL" => Some("Equal"),
        "+" | "PLUS" => Some("Plus"),
        "," | "COMMA" => Some("Comma"),
        "." | "PERIOD" => Some("Period"),
        "/" | "SLASH" => Some("Slash"),
        "\\" | "BACKSLASH" => Some("Backslash"),
        ";" | "SEMICOLON" => Some("Semicolon"),
        "'" | "QUOTE" => Some("Quote"),
        "`" | "BACKQUOTE" => Some("Backquote"),
        "RETURN" | "ENTER" => Some("Enter"),
        "ESC" | "ESCAPE" => Some("Escape"),
        "SPACEBAR" | "SPACE" => Some("Space"),
        "PGUP" | "PAGEUP" => Some("PageUp"),
        "PGDN" | "PAGEDOWN" => Some("PageDown"),
        "ARROWLEFT" | "LEFT" => Some("ArrowLeft"),
        "ARROWRIGHT" | "RIGHT" => Some("ArrowRight"),
        "ARROWUP" | "UP" => Some("ArrowUp"),
        "ARROWDOWN" | "DOWN" => Some("ArrowDown"),
        "HOME" => Some("Home"),
        "END" => Some("End"),
        "BACKSPACE" => Some("Backspace"),
        "DELETE" | "DEL" => Some("Delete"),
        "INSERT" | "INS" => Some("Insert"),
        "TAB" => Some("Tab"),
        "NUMPADADD" | "ADD" => Some("NumpadAdd"),
        "NUMPADSUBTRACT" | "SUBTRACT" => Some("NumpadSubtract"),
        _ => None,
    }
}

const ASCII_LETTERS: [&str; 26] = [
    "A", "B", "C", "D", "E", "F", "G", "H", "I", "J", "K", "L", "M", "N", "O", "P", "Q", "R", "S",
    "T", "U", "V", "W", "X", "Y", "Z",
];

const ASCII_DIGITS: [&str; 10] = ["0", "1", "2", "3", "4", "5", "6", "7", "8", "9"];

const FUNCTION_KEYS: [&str; 24] = [
    "F1", "F2", "F3", "F4", "F5", "F6", "F7", "F8", "F9", "F10", "F11", "F12", "F13", "F14", "F15",
    "F16", "F17", "F18", "F19", "F20", "F21", "F22", "F23", "F24",
];

fn function_key_static(upper: &str) -> Option<&'static str> {
    let rest = upper.strip_prefix('F')?;
    if rest.is_empty() || !rest.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    let idx: usize = rest.parse().ok()?;
    if (1..=24).contains(&idx) {
        Some(FUNCTION_KEYS[idx - 1])
    } else {
        None
    }
}

#[must_use]
pub fn parse_modifier_token(raw: &str) -> Option<ModifierToken> {
    let lower = raw.to_ascii_lowercase();
    match lower.as_str() {
        "mod" | "cmdorctrl" | "commandorcontrol" => Some(ModifierToken::Mod),
        "cmd" | "command" | "meta" => Some(ModifierToken::Cmd),
        "ctrl" | "control" => Some(ModifierToken::Ctrl),
        "alt" | "option" | "opt" => Some(ModifierToken::Alt),
        "shift" => Some(ModifierToken::Shift),
        _ => match raw {
            "⌘" => Some(ModifierToken::Cmd),
            "⌃" => Some(ModifierToken::Ctrl),
            "⌥" => Some(ModifierToken::Alt),
            "⇧" => Some(ModifierToken::Shift),
            _ => None,
        },
    }
}

fn apply_modifier(parsed: &mut ParsedKeybinding, modifier: ModifierToken) {
    match modifier {
        ModifierToken::Mod => parsed.mod_key = true,
        ModifierToken::Cmd => parsed.meta = true,
        ModifierToken::Ctrl => parsed.control = true,
        ModifierToken::Alt => parsed.alt = true,
        ModifierToken::Shift => parsed.shift = true,
    }
}

/// `+` is both separator and key: a trailing `+` right after a separator (`Mod++`) is `Plus`.
#[must_use]
pub fn ends_with_plus_key(binding: &str) -> bool {
    let Some(before) = binding.trim_end().strip_suffix('+') else {
        return false;
    };
    let trimmed = before.trim_end();
    trimmed.is_empty() || trimmed.ends_with('+')
}

#[must_use]
pub fn parse_keybinding(binding: &str) -> Option<ParsedKeybinding> {
    let raw_parts: Vec<&str> = binding
        .split('+')
        .map(str::trim)
        .filter(|part| !part.is_empty())
        .collect();

    if raw_parts
        .iter()
        .any(|p| p.eq_ignore_ascii_case("doubletap"))
    {
        return parse_double_tap(&raw_parts);
    }

    let mut parsed = ParsedKeybinding::default();
    for raw_part in raw_parts {
        if let Some(modifier) = parse_modifier_token(raw_part) {
            apply_modifier(&mut parsed, modifier);
            continue;
        }
        if !parsed.key.is_empty() {
            return None;
        }
        let key = normalize_key_token(raw_part)?;
        parsed.key = key.to_owned();
    }
    if parsed.key.is_empty() && ends_with_plus_key(binding) {
        parsed.key = "Plus".to_owned();
    }
    (!parsed.key.is_empty()).then_some(parsed)
}

fn parse_double_tap(raw_parts: &[&str]) -> Option<ParsedKeybinding> {
    let mut modifiers = Vec::new();
    let mut saw_double_tap = false;
    for raw_part in raw_parts {
        if raw_part.eq_ignore_ascii_case("doubletap") {
            if saw_double_tap {
                return None;
            }
            saw_double_tap = true;
            continue;
        }
        let modifier = parse_modifier_token(raw_part)?;
        modifiers.push(modifier);
    }
    if modifiers.is_empty() {
        return None;
    }
    let mut parsed = ParsedKeybinding::default();
    for m in &modifiers {
        apply_modifier(&mut parsed, *m);
    }
    // Retain conflicting flags so normalization emits mixedModifiers.
    if parsed.mod_key && (parsed.meta || parsed.control) {
        parsed.double_tap_modifier = Some(ModifierToken::Mod);
        return Some(parsed);
    }
    if modifiers.len() > 1 {
        return None;
    }
    parsed.double_tap_modifier = Some(modifiers[0]);
    Some(parsed)
}

#[must_use]
pub fn canonicalize_parsed(parsed: &ParsedKeybinding) -> String {
    if let Some(dt) = parsed.double_tap_modifier {
        return format!("DoubleTap+{}", dt.as_str());
    }
    let mut parts = Vec::with_capacity(5);
    if parsed.mod_key {
        parts.push("Mod");
    }
    if parsed.meta {
        parts.push("Cmd");
    }
    if parsed.control {
        parts.push("Ctrl");
    }
    if parsed.alt {
        parts.push("Alt");
    }
    if parsed.shift {
        parts.push("Shift");
    }
    parts.push(&parsed.key);
    parts.join("+")
}

#[must_use]
pub fn is_safe_bare_key(parsed: &ParsedKeybinding) -> bool {
    if parsed.mod_key || parsed.meta || parsed.control || parsed.alt {
        return false;
    }
    if parsed.shift {
        return is_function_key_token(&parsed.key);
    }
    is_function_key_token(&parsed.key)
        || matches!(
            parsed.key.as_str(),
            "Backspace"
                | "Delete"
                | "Enter"
                | "Escape"
                | "Tab"
                | "ArrowLeft"
                | "ArrowRight"
                | "ArrowUp"
                | "ArrowDown"
                | "PageUp"
                | "PageDown"
        )
}

#[must_use]
pub fn is_double_tap_binding(binding: &str) -> bool {
    parse_keybinding(binding).is_some_and(|p| p.double_tap_modifier.is_some())
}

pub fn normalize_keybinding_with_options(
    binding: &str,
    options: NormalizeKeybindingOptions,
) -> Result<String, ReasonCode> {
    let Some(parsed) = parse_keybinding(binding) else {
        return Err(ReasonCode::InvalidFormat);
    };
    if parsed.mod_key && (parsed.meta || parsed.control) {
        return Err(ReasonCode::MixedModifiers);
    }
    if parsed.double_tap_modifier.is_some() {
        return Ok(canonicalize_parsed(&parsed));
    }
    let is_shift_insert = parsed.shift && parsed.key == "Insert";
    let is_bare_allowed = options.allow_bare_keybindings && is_safe_bare_key(&parsed);
    let is_shift_only_allowed = options.allow_shift_only_keybindings
        && parsed.shift
        && !parsed.mod_key
        && !parsed.meta
        && !parsed.control
        && !parsed.alt;
    if !parsed.mod_key
        && !parsed.meta
        && !parsed.control
        && !parsed.alt
        && !is_shift_insert
        && !is_bare_allowed
        && !is_shift_only_allowed
    {
        return Err(ReasonCode::ModifierRequired);
    }
    Ok(canonicalize_parsed(&parsed))
}

/// `,` is both list separator and Comma key: rejoin `Mod+,`.
#[must_use]
pub fn split_keybinding_list(input: &str) -> Vec<String> {
    let mut pieces: Vec<String> = Vec::new();
    for piece in input.split(',') {
        if let Some(prev) = pieces.last_mut()
            && piece.trim().is_empty()
            && prev.trim_end().ends_with('+')
            && !ends_with_plus_key(prev)
        {
            prev.push(',');
            continue;
        }
        pieces.push(piece.to_owned());
    }
    pieces
}

pub fn normalize_keybinding_list_with_options(
    input: &str,
    options: NormalizeKeybindingOptions,
) -> Result<Vec<String>, ReasonCode> {
    let trimmed = input.trim();
    if trimmed.is_empty() {
        return Ok(Vec::new());
    }
    let mut normalized = Vec::new();
    for piece in split_keybinding_list(trimmed) {
        let value = normalize_keybinding_with_options(&piece, options)?;
        if !normalized.contains(&value) {
            normalized.push(value);
        }
    }
    Ok(normalized)
}

pub fn normalize_keybinding_array_with_options(
    input: &[String],
    options: NormalizeKeybindingOptions,
) -> Result<Vec<String>, ReasonCode> {
    let mut normalized = Vec::new();
    for binding in input {
        for value in normalize_keybinding_list_with_options(binding, options)? {
            if !normalized.contains(&value) {
                normalized.push(value);
            }
        }
    }
    Ok(normalized)
}

#[must_use]
pub fn normalize_options_for_definition(
    def: Option<&KeybindingDefinition>,
) -> NormalizeKeybindingOptions {
    NormalizeKeybindingOptions {
        allow_bare_keybindings: def.is_some_and(|d| d.allow_bare_keybindings),
        allow_shift_only_keybindings: def.is_some_and(|d| d.allow_shift_only_keybindings),
    }
}

pub fn canonicalize_digit_index_binding(binding: &str) -> Result<String, ReasonCode> {
    let Some(mut parsed) = parse_keybinding(binding) else {
        return Err(ReasonCode::DigitKeyRequired);
    };
    if parsed.double_tap_modifier.is_some() || !is_digit_1_to_9(&parsed.key) {
        return Err(ReasonCode::DigitKeyRequired);
    }
    if parsed.mod_key && (parsed.meta || parsed.control) {
        return Err(ReasonCode::MixedModifiers);
    }
    if !parsed.mod_key && !parsed.meta && !parsed.control && !parsed.alt {
        return Err(ReasonCode::ModifierRequired);
    }
    parsed.key = "1".to_owned();
    Ok(canonicalize_parsed(&parsed))
}

fn finalize_digit_index(action_id: &str, items: Vec<String>) -> Result<Vec<String>, ReasonCode> {
    if !is_digit_index_action_id(action_id) {
        return Ok(items);
    }
    let mut out = Vec::new();
    for b in items {
        let canon = canonicalize_digit_index_binding(&b)?;
        if !out.contains(&canon) {
            out.push(canon);
        }
    }
    Ok(out)
}

pub fn normalize_keybinding_list_for_action(
    action_id: &str,
    input: &str,
) -> Result<Vec<String>, ReasonCode> {
    let opts = normalize_options_for_definition(get_keybinding_definition(action_id));
    let items = normalize_keybinding_list_with_options(input, opts)?;
    finalize_digit_index(action_id, items)
}

pub fn normalize_keybinding_array_for_action(
    action_id: &str,
    input: &[String],
) -> Result<Vec<String>, ReasonCode> {
    let opts = normalize_options_for_definition(get_keybinding_definition(action_id));
    let items = normalize_keybinding_array_with_options(input, opts)?;
    finalize_digit_index(action_id, items)
}
