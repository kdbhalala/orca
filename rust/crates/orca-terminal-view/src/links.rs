//! OSC 8 hyperlink lookup, plain URL detection, URL safety validation, and click modifiers.

use std::sync::OnceLock;

use alacritty_terminal::grid::Dimensions;
use alacritty_terminal::index::{Column, Line, Point};
use alacritty_terminal::term::Term;
use alacritty_terminal::term::cell::Flags;
use gpui::Modifiers;
use regex::Regex;

use crate::session::TermEventProxy;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct LinkSpan {
    pub start: Point,
    pub end: Point,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HoveredLink {
    pub uri: String,
    pub spans: Vec<LinkSpan>,
}

impl HoveredLink {
    #[must_use]
    pub fn contains(&self, point: Point) -> bool {
        self.spans
            .iter()
            .any(|span| point >= span.start && point <= span.end)
    }
}

/// Returns `true` when modifiers match the platform link-open chord:
/// Cmd-click on macOS, Ctrl-click on Linux and Windows.
#[must_use]
pub fn is_open_link_modifier(mods: &Modifiers) -> bool {
    is_open_link_modifier_for(mods, cfg!(target_os = "macos"))
}

/// Platform-explicit modifier check so cross-platform behavior is unit-testable anywhere.
#[must_use]
pub fn is_open_link_modifier_for(mods: &Modifiers, is_mac: bool) -> bool {
    if is_mac {
        mods.platform && !mods.control && !mods.alt
    } else {
        mods.control && !mods.platform && !mods.alt
    }
}

/// Only allow launching safe external schemes (`http`, `https`, `mailto`).
/// Rejects `javascript:`, `file:`, `data:`, control chars, and empty URLs.
#[must_use]
pub fn is_safe_url(uri: &str) -> bool {
    if uri.is_empty() || uri.chars().any(char::is_control) {
        return false;
    }
    let lower = uri.to_ascii_lowercase();
    if let Some(rest) = lower
        .strip_prefix("https://")
        .or_else(|| lower.strip_prefix("http://"))
    {
        return !rest.is_empty() && !rest.chars().any(char::is_whitespace);
    }
    if let Some(rest) = lower.strip_prefix("mailto:") {
        return rest.contains('@') && !rest.chars().any(char::is_whitespace);
    }
    false
}

/// Detect an OSC 8 hyperlink or plain URL under `point` (including soft-wrapped lines).
#[must_use]
pub fn detect_link_at(term: &Term<TermEventProxy>, point: Point) -> Option<HoveredLink> {
    let grid = term.grid();
    let cols = term.columns();
    if cols == 0 || point.column.0 >= cols {
        return None;
    }
    let top = grid.topmost_line().0;
    let bottom = grid.bottommost_line().0;
    if point.line.0 < top || point.line.0 > bottom {
        return None;
    }

    if let Some(link) = detect_osc8_link(term, point) {
        return Some(link);
    }
    detect_plain_url(term, point)
}

fn detect_osc8_link(term: &Term<TermEventProxy>, point: Point) -> Option<HoveredLink> {
    let grid = term.grid();
    let cols = term.columns();
    let top = grid.topmost_line().0;
    let bottom = grid.bottommost_line().0;
    let target = grid[point.line][point.column].hyperlink()?;
    if !is_safe_url(target.uri()) {
        return None;
    }

    let same_link = |pt: Point| -> bool {
        grid[pt.line][pt.column]
            .hyperlink()
            .is_some_and(|hl| hl.id() == target.id() && hl.uri() == target.uri())
    };

    // Walk backward across contiguous cells (and soft-wrapped row boundaries).
    let mut start = point;
    loop {
        if start.column.0 > 0 {
            let prev = Point::new(start.line, Column(start.column.0 - 1));
            if same_link(prev) {
                start = prev;
                continue;
            }
            break;
        }
        if start.line.0 > top {
            let prev_line = Line(start.line.0 - 1);
            if grid[prev_line][Column(cols - 1)]
                .flags
                .contains(Flags::WRAPLINE)
            {
                let prev = Point::new(prev_line, Column(cols - 1));
                if same_link(prev) {
                    start = prev;
                    continue;
                }
            }
        }
        break;
    }

    // Walk forward across contiguous cells (and soft-wrapped row boundaries).
    let mut end = point;
    loop {
        if end.column.0 + 1 < cols {
            let next = Point::new(end.line, Column(end.column.0 + 1));
            if same_link(next) {
                end = next;
                continue;
            }
            break;
        }
        if end.line.0 < bottom
            && grid[end.line][Column(cols - 1)]
                .flags
                .contains(Flags::WRAPLINE)
        {
            let next = Point::new(Line(end.line.0 + 1), Column(0));
            if same_link(next) {
                end = next;
                continue;
            }
        }
        break;
    }

    Some(HoveredLink {
        uri: target.uri().to_owned(),
        spans: vec![LinkSpan { start, end }],
    })
}

fn plain_url_regex() -> Option<&'static Regex> {
    static RE: OnceLock<Option<Regex>> = OnceLock::new();
    RE.get_or_init(|| {
        Regex::new(r#"(?:https?://[^\s<>"'`\x1b]+|mailto:[A-Za-z0-9._%+\-]+@[A-Za-z0-9.\-]+\.[A-Za-z]{2,})"#).ok()
    })
    .as_ref()
}

fn trim_trailing_url_punctuation(mut s: &str) -> &str {
    while let Some(last) = s.chars().next_back() {
        let strip = match last {
            '.' | ',' | ';' | ':' | '!' | '?' | '\'' | '"' | ']' | '}' | '>' => true,
            ')' => {
                let open = s.chars().filter(|&c| c == '(').count();
                let close = s.chars().filter(|&c| c == ')').count();
                close > open
            }
            _ => false,
        };
        if strip {
            s = &s[..s.len() - last.len_utf8()];
        } else {
            break;
        }
    }
    s
}

fn detect_plain_url(term: &Term<TermEventProxy>, point: Point) -> Option<HoveredLink> {
    let re = plain_url_regex()?;
    let grid = term.grid();
    let cols = term.columns();
    let top = grid.topmost_line().0;
    let bottom = grid.bottommost_line().0;

    // Expand to full soft-wrapped logical line.
    let mut line_start = point.line.0;
    while line_start > top
        && grid[Line(line_start - 1)][Column(cols - 1)]
            .flags
            .contains(Flags::WRAPLINE)
    {
        line_start -= 1;
    }
    let mut line_end = point.line.0;
    while line_end < bottom
        && grid[Line(line_end)][Column(cols - 1)]
            .flags
            .contains(Flags::WRAPLINE)
    {
        line_end += 1;
    }

    let mut text = String::with_capacity(((line_end - line_start + 1) as usize) * cols);
    let mut points: Vec<(usize, Point)> = Vec::with_capacity(text.capacity());
    for row in line_start..=line_end {
        let line = Line(row);
        let grid_row = &grid[line];
        for col in 0..cols {
            let cell = &grid_row[Column(col)];
            if cell
                .flags
                .intersects(Flags::WIDE_CHAR_SPACER | Flags::LEADING_WIDE_CHAR_SPACER)
            {
                continue;
            }
            let off = text.len();
            text.push(if cell.c == '\t' { ' ' } else { cell.c });
            points.push((off, Point::new(line, Column(col))));
        }
    }

    for m in re.find_iter(&text) {
        let raw = m.as_str();
        let trimmed = trim_trailing_url_punctuation(raw);
        if trimmed.is_empty() || !is_safe_url(trimmed) {
            continue;
        }
        let end_byte = m.start() + trimmed.len();
        let start_idx = points.partition_point(|&(off, _)| off < m.start());
        let end_idx = points
            .partition_point(|&(off, _)| off < end_byte)
            .saturating_sub(1);
        let Some(&(_, start)) = points.get(start_idx) else {
            continue;
        };
        let Some(&(_, end)) = points.get(end_idx) else {
            continue;
        };
        if point >= start && point <= end {
            return Some(HoveredLink {
                uri: trimmed.to_owned(),
                spans: vec![LinkSpan { start, end }],
            });
        }
    }

    None
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::session::TerminalSession;

    #[test]
    fn detects_osc8_and_plain_urls_and_rejects_unsafe_schemes() {
        let session = TerminalSession::headless(60, 6, 1_000);
        session.feed_bytes(
            b"\x1b]8;id=doc;https://orca.example/docs\x07Docs Link\x1b]8;;\x07\r\n\
              Visit (https://en.wikipedia.org/wiki/Rust_(lang)).\r\n\
              Bad \x1b]8;;javascript:alert(1)\x07click\x1b]8;;\x07\r\n\
              Mail me@example.com or mailto:me@example.com.",
        );
        let term = session.term();
        let guard = term.lock();

        let osc8 = detect_link_at(&guard, Point::new(Line(0), Column(2))).expect("osc8 link");
        assert_eq!(osc8.uri, "https://orca.example/docs");
        assert!(osc8.contains(Point::new(Line(0), Column(0))));
        assert!(osc8.contains(Point::new(Line(0), Column(8))));
        assert!(!osc8.contains(Point::new(Line(0), Column(9))));

        let plain = detect_link_at(&guard, Point::new(Line(1), Column(10))).expect("plain url");
        assert_eq!(plain.uri, "https://en.wikipedia.org/wiki/Rust_(lang)");

        // Unsafe javascript: scheme is ignored.
        assert!(detect_link_at(&guard, Point::new(Line(2), Column(5))).is_none());

        let mailto = detect_link_at(&guard, Point::new(Line(3), Column(25))).expect("mailto link");
        assert_eq!(mailto.uri, "mailto:me@example.com");
    }

    #[test]
    fn open_link_modifier_follows_platform_convention() {
        let cmd = Modifiers {
            platform: true,
            ..Default::default()
        };
        let ctrl = Modifiers {
            control: true,
            ..Default::default()
        };
        assert!(is_open_link_modifier_for(&cmd, true));
        assert!(!is_open_link_modifier_for(&ctrl, true));
        assert!(is_open_link_modifier_for(&ctrl, false));
        assert!(!is_open_link_modifier_for(&cmd, false));
    }

    #[test]
    fn url_safety_allowlist() {
        assert!(is_safe_url("https://example.com"));
        assert!(is_safe_url("http://localhost:8080/test"));
        assert!(is_safe_url("mailto:user@example.com"));
        assert!(!is_safe_url("javascript:alert(1)"));
        assert!(!is_safe_url("file:///etc/passwd"));
        assert!(!is_safe_url("data:text/html,<script>"));
        assert!(!is_safe_url("https://example.com/\x1b[31m"));
        assert!(!is_safe_url("https://"));
    }
}
