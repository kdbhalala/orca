//! Snapshot shape matches `TerminalSnapshot` in `src/main/daemon/protocol/terminal-snapshot.ts`
//! (JSON camelCase) so mobile and the renderer replay it unchanged.

use alacritty_terminal::grid::{Cursor, Dimensions, Grid};
use alacritty_terminal::index::{Column, Line};
use alacritty_terminal::term::TermMode;
use alacritty_terminal::term::cell::{Cell, Flags};
use alacritty_terminal::vte::ansi::{Color, NamedColor};
use serde::{Deserialize, Serialize};
use std::fmt::Write;

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TerminalModes {
    pub bracketed_paste: bool,
    pub mouse_tracking: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub mouse_tracking_mode: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub sgr_mouse_mode: Option<bool>,
    pub application_cursor: bool,
    pub alternate_screen: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub kitty_keyboard_flags: Option<u8>,
}

impl TerminalModes {
    pub(crate) fn from_mode(m: &TermMode) -> Self {
        let tracking = if m.contains(TermMode::MOUSE_MOTION) {
            Some("any")
        } else if m.contains(TermMode::MOUSE_DRAG) {
            Some("drag")
        } else if m.contains(TermMode::MOUSE_REPORT_CLICK) {
            Some("vt200")
        } else {
            None
        };
        let kitty = [
            (TermMode::DISAMBIGUATE_ESC_CODES, 1u8),
            (TermMode::REPORT_EVENT_TYPES, 2),
            (TermMode::REPORT_ALTERNATE_KEYS, 4),
            (TermMode::REPORT_ALL_KEYS_AS_ESC, 8),
            (TermMode::REPORT_ASSOCIATED_TEXT, 16),
        ]
        .iter()
        .filter(|(f, _)| m.contains(*f))
        .fold(0u8, |a, (_, b)| a | b);
        Self {
            bracketed_paste: m.contains(TermMode::BRACKETED_PASTE),
            mouse_tracking: tracking.is_some(),
            mouse_tracking_mode: tracking.map(str::to_owned),
            sgr_mouse_mode: Some(m.contains(TermMode::SGR_MOUSE)),
            application_cursor: m.contains(TermMode::APP_CURSOR),
            alternate_screen: m.contains(TermMode::ALT_SCREEN),
            kitty_keyboard_flags: (kitty != 0).then_some(kitty),
        }
    }

    /// TS: `buildRehydrateSequences`. Order matters: alt-screen first.
    pub fn rehydrate_sequences(&self) -> String {
        let mut s = String::new();
        if self.alternate_screen {
            s.push_str("\x1b[0m\x1b[?1049h");
        }
        if self.bracketed_paste {
            s.push_str("\x1b[?2004h");
        }
        if self.application_cursor {
            s.push_str("\x1b[?1h");
        }
        let code = match self.mouse_tracking_mode.as_deref() {
            Some("vt200") => Some("1000"),
            Some("drag") => Some("1002"),
            Some("any") => Some("1003"),
            _ => None,
        };
        if let Some(c) = code {
            let _ = write!(s, "\x1b[?{c}h");
        }
        if self.sgr_mouse_mode == Some(true) {
            s.push_str("\x1b[?1006h");
        } else if code.is_some() {
            s.push_str("\x1b[?1006l");
        }
        s
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TerminalSnapshot {
    pub snapshot_ansi: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub pending_escape_tail_ansi: Option<String>,
    pub scrollback_ansi: String,
    pub rehydrate_sequences: String,
    pub cwd: Option<String>,
    pub modes: TerminalModes,
    pub cols: usize,
    pub rows: usize,
    pub scrollback_lines: usize,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub last_title: Option<String>,
}

fn push_color(s: &mut String, c: Color, fg: bool) {
    let base = if fg { 30 } else { 40 };
    match c {
        Color::Spec(rgb) => {
            let _ = write!(
                s,
                ";{};2;{};{};{}",
                if fg { 38 } else { 48 },
                rgb.r,
                rgb.g,
                rgb.b
            );
        }
        Color::Indexed(i) if i < 8 => {
            let _ = write!(s, ";{}", base + u32::from(i));
        }
        Color::Indexed(i) if i < 16 => {
            let _ = write!(s, ";{}", base + 60 + u32::from(i) - 8);
        }
        Color::Indexed(i) => {
            let _ = write!(s, ";{};5;{i}", if fg { 38 } else { 48 });
        }
        Color::Named(n) => {
            let idx = match n {
                NamedColor::Foreground
                | NamedColor::Background
                | NamedColor::Cursor
                | NamedColor::BrightForeground
                | NamedColor::DimForeground => return,
                n if (n as usize) < 16 => n as usize,
                // Dim variants fold to the base 8 colours; the DIM flag carries the intensity.
                n => (n as usize).saturating_sub(NamedColor::DimBlack as usize),
            };
            push_color(s, Color::Indexed(idx as u8), fg);
        }
    }
}

fn is_default(c: Color, fg: bool) -> bool {
    matches!(c, Color::Named(NamedColor::Foreground)) && fg
        || matches!(c, Color::Named(NamedColor::Background)) && !fg
}

#[derive(PartialEq, Clone)]
struct Pen {
    fg: Color,
    bg: Color,
    flags: Flags,
}

impl Pen {
    fn of(c: &Cell) -> Self {
        let mask = Flags::INVERSE
            | Flags::BOLD
            | Flags::ITALIC
            | Flags::UNDERLINE
            | Flags::DIM
            | Flags::HIDDEN
            | Flags::STRIKEOUT
            | Flags::DOUBLE_UNDERLINE;
        Self {
            fg: c.fg,
            bg: c.bg,
            flags: c.flags & mask,
        }
    }

    fn sgr(&self) -> String {
        let mut s = String::from("\x1b[0");
        for (f, code) in [
            (Flags::BOLD, 1),
            (Flags::DIM, 2),
            (Flags::ITALIC, 3),
            (Flags::UNDERLINE, 4),
            (Flags::INVERSE, 7),
            (Flags::HIDDEN, 8),
            (Flags::STRIKEOUT, 9),
            (Flags::DOUBLE_UNDERLINE, 21),
        ] {
            if self.flags.contains(f) {
                let _ = write!(s, ";{code}");
            }
        }
        if !is_default(self.fg, true) {
            push_color(&mut s, self.fg, true);
        }
        if !is_default(self.bg, false) {
            push_color(&mut s, self.bg, false);
        }
        s.push('m');
        s
    }
}

/// Serialise `grid` rows `[-history_rows, screen_lines)`. Rows are joined with CRLF unless
/// the row wrapped (soft wrap), so replay at the same width reflows identically.
pub(crate) fn serialize_grid(grid: &Grid<Cell>, history_rows: usize, cursor: bool) -> String {
    let cols = grid.columns();
    let screen = grid.screen_lines();
    let hist = grid.history_size().min(history_rows);
    let mut out = String::with_capacity((hist + screen) * 16);
    let mut pen = Pen {
        fg: Color::Named(NamedColor::Foreground),
        bg: Color::Named(NamedColor::Background),
        flags: Flags::empty(),
    };
    let mut link: Option<String> = None;
    let first = -(hist as i32);
    let mut continued = false;
    for line in first..screen as i32 {
        let row = &grid[Line(line)];
        let mut end = cols;
        while end > 0 && is_blank(&row[Column(end - 1)]) {
            end -= 1;
        }
        // Replay wraps only when a cell is printed on the next row, even a blank one.
        if continued {
            end = end.max(1);
        }
        for x in 0..end {
            let cell = &row[Column(x)];
            if cell
                .flags
                .intersects(Flags::WIDE_CHAR_SPACER | Flags::LEADING_WIDE_CHAR_SPACER)
            {
                continue;
            }
            let p = Pen::of(cell);
            if p != pen {
                out.push_str(&p.sgr());
                pen = p;
            }
            let uri = cell.hyperlink().map(|h| h.uri().to_owned());
            if uri != link {
                let _ = write!(out, "\x1b]8;;{}\x1b\\", uri.as_deref().unwrap_or(""));
                link = uri;
            }
            out.push(cell.c);
            if let Some(z) = cell.zerowidth() {
                out.extend(z);
            }
        }
        if link.take().is_some() {
            out.push_str("\x1b]8;;\x1b\\");
        }
        let wrapped = cols > 0 && row[Column(cols - 1)].flags.contains(Flags::WRAPLINE);
        if line + 1 < screen as i32 && !wrapped {
            out.push_str("\r\n");
        }
        continued = wrapped;
    }
    out.push_str("\x1b[0m");
    if cursor {
        push_cursor(&mut out, grid, &grid.saved_cursor);
        out.push_str("\x1b7");
        push_cursor(&mut out, grid, &grid.cursor);
    }
    out
}

/// Moves to `cursor` and sets its pen. A pending wrap has no escape sequence, so the last
/// cell is printed again to re-arm it.
fn push_cursor(out: &mut String, grid: &Grid<Cell>, cursor: &Cursor<Cell>) {
    let line = cursor.point.line.0 + 1;
    let pen = Pen::of(&cursor.template).sgr();
    if !cursor.input_needs_wrap {
        let _ = write!(out, "{pen}\x1b[{line};{}H", cursor.point.column.0 + 1);
        return;
    }
    let row = &grid[cursor.point.line];
    let mut column = cursor.point.column;
    if row[column].flags.contains(Flags::WIDE_CHAR_SPACER) && column.0 > 0 {
        column -= 1;
    }
    let cell = &row[column];
    let uri = cell.hyperlink().map(|h| h.uri().to_owned());
    let _ = write!(out, "\x1b[{line};{}H{}", column.0 + 1, Pen::of(cell).sgr());
    if let Some(uri) = &uri {
        let _ = write!(out, "\x1b]8;;{uri}\x1b\\");
    }
    out.push(cell.c);
    out.extend(cell.zerowidth().into_iter().flatten());
    if uri.is_some() {
        out.push_str("\x1b]8;;\x1b\\");
    }
    out.push_str(&pen);
}

fn is_blank(c: &Cell) -> bool {
    c.c == ' '
        && matches!(c.bg, Color::Named(NamedColor::Background))
        && c.extra.is_none()
        && !c
            .flags
            .intersects(Flags::INVERSE | Flags::UNDERLINE | Flags::STRIKEOUT | Flags::WRAPLINE)
}
