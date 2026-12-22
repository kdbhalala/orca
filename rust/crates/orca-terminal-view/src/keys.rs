//! Keyboard-to-PTY VT escape encoding, platform shortcuts, and bracketed paste.
//! Follows Zed's `crates/terminal/src/mappings/keys.rs` conventions.

use std::borrow::Cow;

use alacritty_terminal::term::TermMode;
use gpui::Keystroke;

/// Bracketed paste start/end markers (DECSET 2004).
pub const BRACKETED_PASTE_START: &str = "\x1b[200~";
pub const BRACKETED_PASTE_END: &str = "\x1b[201~";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TerminalShortcut {
    Copy,
    Paste,
    SelectAll,
    Search,
    SearchNext,
    SearchPrev,
    SplitHorizontal,
    SplitVertical,
    ClosePane,
    FocusNextPane,
    FocusPrevPane,
    FocusPaneLeft,
    FocusPaneRight,
    FocusPaneUp,
    FocusPaneDown,
    ToggleFloatingTerminal,
}

/// Map an `orca-keymap` action ID onto a terminal shortcut if applicable.
#[must_use]
pub fn action_id_to_terminal_shortcut(action_id: &str) -> Option<TerminalShortcut> {
    match action_id {
        "terminal.copySelection" => Some(TerminalShortcut::Copy),
        "terminal.paste" => Some(TerminalShortcut::Paste),
        "terminal.selectAll" => Some(TerminalShortcut::SelectAll),
        "terminal.search" => Some(TerminalShortcut::Search),
        "terminal.splitRight" => Some(TerminalShortcut::SplitHorizontal),
        "terminal.splitDown" => Some(TerminalShortcut::SplitVertical),
        "terminal.closePane" => Some(TerminalShortcut::ClosePane),
        "terminal.focusNextPane" => Some(TerminalShortcut::FocusNextPane),
        "terminal.focusPreviousPane" => Some(TerminalShortcut::FocusPrevPane),
        "floatingTerminal.toggle" => Some(TerminalShortcut::ToggleFloatingTerminal),
        _ => None,
    }
}

/// Resolve a terminal shortcut using `orca-keymap`'s active `KeymapState` when initialized,
/// falling back to the built-in platform defaults.
/// Never steals bare `Ctrl+C` on Linux/Windows without a shift modifier so SIGINT reaches the PTY.
#[must_use]
pub fn resolve_terminal_shortcut(
    ks: &Keystroke,
    state: Option<&orca_keymap::KeymapState>,
    has_selection: bool,
) -> Option<TerminalShortcut> {
    if let Some(km) = state {
        let opts = orca_keymap::KeybindingMatchOptions {
            context: orca_keymap::KeybindingContext::Terminal,
            terminal_shortcut_policy: orca_keymap::TerminalShortcutPolicy::OrcaFirst,
        };
        if let Some(action_id) = km.dispatcher.match_gpui_keystroke(ks, opts)
            && let Some(shortcut) = action_id_to_terminal_shortcut(action_id)
        {
            if shortcut == TerminalShortcut::Copy
                && !km.snapshot.platform.is_mac()
                && !ks.modifiers.shift
                && !has_selection
            {
                return None;
            }
            if shortcut == TerminalShortcut::Paste
                && !km.snapshot.platform.is_mac()
                && !ks.modifiers.shift
                && !km.snapshot.overrides.contains_key("terminal.paste")
            {
                return None;
            }
            return Some(shortcut);
        }
    }
    match_shortcut(ks)
}

/// Detect terminal shortcuts using Cmd on macOS and Ctrl+Shift / Ctrl+Alt / F3 on Linux/Windows.
#[must_use]
pub fn match_shortcut(ks: &Keystroke) -> Option<TerminalShortcut> {
    match_shortcut_for(ks, cfg!(target_os = "macos"))
}

/// Platform-explicit shortcut check so cross-platform behavior is unit-testable anywhere.
#[must_use]
pub fn match_shortcut_for(ks: &Keystroke, is_mac: bool) -> Option<TerminalShortcut> {
    let m = &ks.modifiers;
    let key = ks.key.to_ascii_lowercase();
    if is_mac {
        if m.platform && !m.control && !m.alt && !m.shift {
            return match key.as_str() {
                "c" => Some(TerminalShortcut::Copy),
                "v" => Some(TerminalShortcut::Paste),
                "a" => Some(TerminalShortcut::SelectAll),
                "f" => Some(TerminalShortcut::Search),
                "g" => Some(TerminalShortcut::SearchNext),
                "d" => Some(TerminalShortcut::SplitHorizontal),
                "w" => Some(TerminalShortcut::ClosePane),
                "]" => Some(TerminalShortcut::FocusNextPane),
                "[" => Some(TerminalShortcut::FocusPrevPane),
                _ => None,
            };
        }
        if m.platform && m.shift && !m.control && !m.alt {
            return match key.as_str() {
                "g" => Some(TerminalShortcut::SearchPrev),
                "d" => Some(TerminalShortcut::SplitVertical),
                "o" => Some(TerminalShortcut::ToggleFloatingTerminal),
                _ => None,
            };
        }
        if m.platform && m.alt && !m.control && !m.shift {
            return match key.as_str() {
                "left" => Some(TerminalShortcut::FocusPaneLeft),
                "right" => Some(TerminalShortcut::FocusPaneRight),
                "up" => Some(TerminalShortcut::FocusPaneUp),
                "down" => Some(TerminalShortcut::FocusPaneDown),
                _ => None,
            };
        }
        return None;
    }

    if m.control && m.shift && !m.platform && !m.alt {
        return match key.as_str() {
            "c" => Some(TerminalShortcut::Copy),
            "v" => Some(TerminalShortcut::Paste),
            "a" => Some(TerminalShortcut::SelectAll),
            "f" => Some(TerminalShortcut::Search),
            "d" => Some(TerminalShortcut::SplitHorizontal),
            "e" => Some(TerminalShortcut::SplitVertical),
            "w" => Some(TerminalShortcut::ClosePane),
            "]" => Some(TerminalShortcut::FocusNextPane),
            "[" => Some(TerminalShortcut::FocusPrevPane),
            "o" => Some(TerminalShortcut::ToggleFloatingTerminal),
            _ => None,
        };
    }
    if m.control && m.alt && !m.platform && !m.shift {
        return match key.as_str() {
            "left" => Some(TerminalShortcut::FocusPaneLeft),
            "right" => Some(TerminalShortcut::FocusPaneRight),
            "up" => Some(TerminalShortcut::FocusPaneUp),
            "down" => Some(TerminalShortcut::FocusPaneDown),
            _ => None,
        };
    }
    if !m.control && !m.platform && !m.alt && key == "f3" {
        return Some(if m.shift {
            TerminalShortcut::SearchPrev
        } else {
            TerminalShortcut::SearchNext
        });
    }
    None
}

/// Encode clipboard text for PTY write, honoring DECSET 2004 bracketed paste.
/// Strips every ESC and C1 control (U+009B is a one-character CSI), so pasted text cannot
/// escape bracketed mode or inject terminal control sequences.
#[must_use]
pub fn encode_paste(text: &str, mode: TermMode) -> Vec<u8> {
    let bracketed = mode.contains(TermMode::BRACKETED_PASTE);
    let mut out = String::with_capacity(text.len() + 12);
    if bracketed {
        out.push_str(BRACKETED_PASTE_START);
    }
    let mut chars = text
        .chars()
        .filter(|&c| c != '\x1b' && !('\u{80}'..='\u{9f}').contains(&c))
        .peekable();
    while let Some(c) = chars.next() {
        match c {
            '\n' if !bracketed => out.push('\r'),
            // CRLF becomes one CR: the LF that follows supplies it.
            '\r' if !bracketed && chars.peek() == Some(&'\n') => {}
            c => out.push(c),
        }
    }
    if bracketed {
        out.push_str(BRACKETED_PASTE_END);
    }
    out.into_bytes()
}

#[derive(Debug, PartialEq, Eq)]
enum TerminalModifiers {
    None,
    Alt,
    Ctrl,
    Shift,
    CtrlShift,
    Other,
}

impl TerminalModifiers {
    fn from_keystroke(ks: &Keystroke) -> Self {
        match (
            ks.modifiers.alt,
            ks.modifiers.control,
            ks.modifiers.shift,
            ks.modifiers.platform,
        ) {
            (false, false, false, false) => Self::None,
            (true, false, false, false) => Self::Alt,
            (false, true, false, false) => Self::Ctrl,
            (false, false, true, false) => Self::Shift,
            (false, true, true, false) => Self::CtrlShift,
            _ => Self::Other,
        }
    }

    const fn any(&self) -> bool {
        !matches!(self, Self::None)
    }
}

/// Convert a GPUI `Keystroke` into bytes to write to the PTY.
#[must_use]
pub fn keystroke_to_bytes(keystroke: &Keystroke, mode: TermMode, option_as_alt: bool) -> Vec<u8> {
    keystroke_to_bytes_for(keystroke, mode, option_as_alt, cfg!(target_os = "macos"))
}

/// Platform-explicit conversion for cross-platform testing.
#[must_use]
pub fn keystroke_to_bytes_for(
    keystroke: &Keystroke,
    mode: TermMode,
    option_as_alt: bool,
    is_mac: bool,
) -> Vec<u8> {
    if let Some(esc) = to_esc_str(keystroke, mode, option_as_alt, is_mac) {
        return esc.as_bytes().to_vec();
    }
    // Never leak Cmd-modified keys to the PTY on macOS.
    if is_mac && keystroke.modifiers.platform {
        return Vec::new();
    }
    if keystroke.modifiers.control {
        return Vec::new();
    }
    if let Some(key_char) = &keystroke.key_char
        && !key_char.is_empty()
    {
        return key_char.as_bytes().to_vec();
    }
    if keystroke.key == "space" {
        return b" ".to_vec();
    }
    if keystroke.key.chars().count() == 1 && !keystroke.modifiers.alt {
        if keystroke.modifiers.shift {
            return keystroke.key.to_uppercase().into_bytes();
        }
        return keystroke.key.as_bytes().to_vec();
    }
    Vec::new()
}

fn to_esc_str(
    keystroke: &Keystroke,
    mode: TermMode,
    option_as_alt: bool,
    is_mac: bool,
) -> Option<Cow<'static, str>> {
    let modifiers = TerminalModifiers::from_keystroke(keystroke);
    let app_cursor = mode.contains(TermMode::APP_CURSOR);

    let manual: Option<&'static str> = match (keystroke.key.as_str(), &modifiers) {
        ("tab", TerminalModifiers::None) => Some("\x09"),
        ("tab", TerminalModifiers::Shift) => Some("\x1b[Z"),
        ("escape", TerminalModifiers::None) => Some("\x1b"),
        ("enter", TerminalModifiers::None) => Some("\x0d"),
        ("enter", TerminalModifiers::Shift) if mode.contains(TermMode::DISAMBIGUATE_ESC_CODES) => {
            Some("\x1b[13;2u")
        }
        ("enter", TerminalModifiers::Shift) => Some("\x1b\r"),
        ("enter", TerminalModifiers::Alt) => Some("\x1b\x0d"),
        ("backspace", TerminalModifiers::None) => Some("\x7f"),
        ("backspace", TerminalModifiers::Shift) => Some("\x7f"),
        ("backspace", TerminalModifiers::Ctrl) => Some("\x08"),
        ("backspace", TerminalModifiers::Alt) => Some("\x1b\x7f"),
        ("space", TerminalModifiers::Ctrl) => Some("\x00"),
        ("home", TerminalModifiers::None) if app_cursor => Some("\x1bOH"),
        ("home", TerminalModifiers::None) => Some("\x1b[H"),
        ("end", TerminalModifiers::None) if app_cursor => Some("\x1bOF"),
        ("end", TerminalModifiers::None) => Some("\x1b[F"),
        ("up", TerminalModifiers::None) if app_cursor => Some("\x1bOA"),
        ("up", TerminalModifiers::None) => Some("\x1b[A"),
        ("down", TerminalModifiers::None) if app_cursor => Some("\x1bOB"),
        ("down", TerminalModifiers::None) => Some("\x1b[B"),
        ("right", TerminalModifiers::None) if app_cursor => Some("\x1bOC"),
        ("right", TerminalModifiers::None) => Some("\x1b[C"),
        ("left", TerminalModifiers::None) if app_cursor => Some("\x1bOD"),
        ("left", TerminalModifiers::None) => Some("\x1b[D"),
        ("back", TerminalModifiers::None) => Some("\x7f"),
        ("insert", TerminalModifiers::None) => Some("\x1b[2~"),
        ("delete", TerminalModifiers::None) => Some("\x1b[3~"),
        ("pageup", TerminalModifiers::None) => Some("\x1b[5~"),
        ("pagedown", TerminalModifiers::None) => Some("\x1b[6~"),
        ("f1", TerminalModifiers::None) => Some("\x1bOP"),
        ("f2", TerminalModifiers::None) => Some("\x1bOQ"),
        ("f3", TerminalModifiers::None) => Some("\x1bOR"),
        ("f4", TerminalModifiers::None) => Some("\x1bOS"),
        ("f5", TerminalModifiers::None) => Some("\x1b[15~"),
        ("f6", TerminalModifiers::None) => Some("\x1b[17~"),
        ("f7", TerminalModifiers::None) => Some("\x1b[18~"),
        ("f8", TerminalModifiers::None) => Some("\x1b[19~"),
        ("f9", TerminalModifiers::None) => Some("\x1b[20~"),
        ("f10", TerminalModifiers::None) => Some("\x1b[21~"),
        ("f11", TerminalModifiers::None) => Some("\x1b[23~"),
        ("f12", TerminalModifiers::None) => Some("\x1b[24~"),
        ("f13", TerminalModifiers::None) => Some("\x1b[25~"),
        ("f14", TerminalModifiers::None) => Some("\x1b[26~"),
        ("f15", TerminalModifiers::None) => Some("\x1b[28~"),
        ("f16", TerminalModifiers::None) => Some("\x1b[29~"),
        ("f17", TerminalModifiers::None) => Some("\x1b[31~"),
        ("f18", TerminalModifiers::None) => Some("\x1b[32~"),
        ("f19", TerminalModifiers::None) => Some("\x1b[33~"),
        ("f20", TerminalModifiers::None) => Some("\x1b[34~"),
        // Caret-notation Ctrl+<key>
        (k, TerminalModifiers::Ctrl | TerminalModifiers::CtrlShift) if k.len() == 1 => {
            ctrl_sequence(k.as_bytes()[0])
        }
        _ => None,
    };
    if let Some(s) = manual {
        return Some(Cow::Borrowed(s));
    }

    if modifiers.any() {
        let code = modifier_code(keystroke);
        let modified = match keystroke.key.as_str() {
            "up" => Some(format!("\x1b[1;{code}A")),
            "down" => Some(format!("\x1b[1;{code}B")),
            "right" => Some(format!("\x1b[1;{code}C")),
            "left" => Some(format!("\x1b[1;{code}D")),
            "home" => Some(format!("\x1b[1;{code}H")),
            "end" => Some(format!("\x1b[1;{code}F")),
            "insert" => Some(format!("\x1b[2;{code}~")),
            "delete" => Some(format!("\x1b[3;{code}~")),
            "pageup" => Some(format!("\x1b[5;{code}~")),
            "pagedown" => Some(format!("\x1b[6;{code}~")),
            "f1" => Some(format!("\x1b[1;{code}P")),
            "f2" => Some(format!("\x1b[1;{code}Q")),
            "f3" => Some(format!("\x1b[1;{code}R")),
            "f4" => Some(format!("\x1b[1;{code}S")),
            "f5" => Some(format!("\x1b[15;{code}~")),
            "f6" => Some(format!("\x1b[17;{code}~")),
            "f7" => Some(format!("\x1b[18;{code}~")),
            "f8" => Some(format!("\x1b[19;{code}~")),
            "f9" => Some(format!("\x1b[20;{code}~")),
            "f10" => Some(format!("\x1b[21;{code}~")),
            "f11" => Some(format!("\x1b[23;{code}~")),
            "f12" => Some(format!("\x1b[24;{code}~")),
            _ => None,
        };
        if let Some(s) = modified {
            return Some(Cow::Owned(s));
        }
    }

    // Option-as-Alt (macOS opt-in) or standard Alt on Linux/Windows.
    if (!is_mac || option_as_alt)
        && keystroke.modifiers.alt
        && keystroke.key.is_ascii()
        && keystroke.key.len() == 1
    {
        let ch = keystroke.key.chars().next()?;
        if modifiers == TerminalModifiers::Alt {
            return Some(Cow::Owned(format!("\x1b{ch}")));
        } else if keystroke.modifiers.shift && !keystroke.modifiers.control {
            return Some(Cow::Owned(format!("\x1b{}", ch.to_ascii_uppercase())));
        } else if keystroke.modifiers.control && ch.is_ascii_lowercase() {
            return Some(Cow::Owned(format!("\x1b{}", (ch as u8 - b'a' + 1) as char)));
        }
    }

    None
}

fn ctrl_sequence(byte: u8) -> Option<&'static str> {
    const TABLE: [&str; 26] = [
        "\x01", "\x02", "\x03", "\x04", "\x05", "\x06", "\x07", "\x08", "\x09", "\x0a", "\x0b",
        "\x0c", "\x0d", "\x0e", "\x0f", "\x10", "\x11", "\x12", "\x13", "\x14", "\x15", "\x16",
        "\x17", "\x18", "\x19", "\x1a",
    ];
    let lower = byte.to_ascii_lowercase();
    if lower.is_ascii_lowercase() {
        return Some(TABLE[(lower - b'a') as usize]);
    }
    match byte {
        b'@' => Some("\x00"),
        b'[' => Some("\x1b"),
        b'\\' => Some("\x1c"),
        b']' => Some("\x1d"),
        b'^' => Some("\x1e"),
        b'_' => Some("\x1f"),
        b'?' => Some("\x7f"),
        _ => None,
    }
}

fn modifier_code(ks: &Keystroke) -> u32 {
    let mut code = 0;
    if ks.modifiers.shift {
        code |= 1;
    }
    if ks.modifiers.alt {
        code |= 2;
    }
    if ks.modifiers.control {
        code |= 4;
    }
    code + 1
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui::Modifiers;

    fn ks(key: &str, mods: Modifiers, key_char: Option<&str>) -> Keystroke {
        Keystroke {
            modifiers: mods,
            key: key.to_owned(),
            key_char: key_char.map(str::to_owned),
        }
    }

    #[test]
    fn shortcuts_respect_platform_convention() {
        let cmd_c = ks(
            "c",
            Modifiers {
                platform: true,
                ..Default::default()
            },
            None,
        );
        let ctrl_shift_c = ks(
            "c",
            Modifiers {
                control: true,
                shift: true,
                ..Default::default()
            },
            None,
        );
        assert_eq!(
            match_shortcut_for(&cmd_c, true),
            Some(TerminalShortcut::Copy)
        );
        assert_eq!(match_shortcut_for(&cmd_c, false), None);
        assert_eq!(
            match_shortcut_for(&ctrl_shift_c, false),
            Some(TerminalShortcut::Copy)
        );
        assert_eq!(match_shortcut_for(&ctrl_shift_c, true), None);
    }

    #[test]
    fn bracketed_paste_wraps_and_strips_escape_injection() {
        let payload = "hello\x1b[201~;rm -rf /";
        let wrapped = encode_paste(payload, TermMode::BRACKETED_PASTE);
        assert_eq!(wrapped, b"\x1b[200~hello[201~;rm -rf /\x1b[201~");
        let plain = encode_paste("a\r\nb\nc", TermMode::empty());
        assert_eq!(plain, b"a\rb\rc");
    }

    #[test]
    fn paste_strips_nested_escape_sequences_in_bracketed_and_plain_modes() {
        let nested = "x\x1b[20\x1b[201~1~y\x1b[200~z";
        let bracketed = encode_paste(nested, TermMode::BRACKETED_PASTE);
        assert!(
            !bracketed[BRACKETED_PASTE_START.len()..bracketed.len() - BRACKETED_PASTE_END.len()]
                .contains(&0x1b)
        );
        assert_eq!(bracketed, b"\x1b[200~x[20[201~1~y[200~z\x1b[201~");

        let plain = encode_paste(nested, TermMode::empty());
        assert!(!plain.contains(&0x1b));
        assert_eq!(plain, b"x[20[201~1~y[200~z");
    }

    #[test]
    fn option_as_alt_and_ctrl_and_app_cursor_encode_correctly() {
        let alt_f = ks(
            "f",
            Modifiers {
                alt: true,
                ..Default::default()
            },
            Some("ƒ"),
        );
        assert_eq!(
            keystroke_to_bytes_for(&alt_f, TermMode::empty(), true, true),
            b"\x1bf"
        );
        assert_eq!(
            keystroke_to_bytes_for(&alt_f, TermMode::empty(), false, true),
            "ƒ".as_bytes()
        );
        assert_eq!(
            keystroke_to_bytes_for(&alt_f, TermMode::empty(), false, false),
            b"\x1bf"
        );

        let ctrl_c = ks(
            "c",
            Modifiers {
                control: true,
                ..Default::default()
            },
            None,
        );
        assert_eq!(
            keystroke_to_bytes_for(&ctrl_c, TermMode::empty(), true, true),
            b"\x03"
        );

        let up = ks("up", Modifiers::default(), None);
        assert_eq!(
            keystroke_to_bytes_for(&up, TermMode::empty(), true, true),
            b"\x1b[A"
        );
        assert_eq!(
            keystroke_to_bytes_for(&up, TermMode::APP_CURSOR, true, true),
            b"\x1bOA"
        );

        let shift_enter = ks(
            "enter",
            Modifiers {
                shift: true,
                ..Default::default()
            },
            None,
        );
        assert_eq!(
            keystroke_to_bytes_for(&shift_enter, TermMode::empty(), true, true),
            b"\x1b\r"
        );
        assert_eq!(
            keystroke_to_bytes_for(&shift_enter, TermMode::DISAMBIGUATE_ESC_CODES, true, true),
            b"\x1b[13;2u"
        );
    }
}
