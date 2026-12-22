//! Full-scrollback literal and regex search over `alacritty_terminal::Term`.

use alacritty_terminal::grid::{Dimensions, Scroll};
use alacritty_terminal::index::{Column, Line, Point};
use alacritty_terminal::term::Term;
use alacritty_terminal::term::cell::Flags;
use regex::RegexBuilder;

use crate::session::TermEventProxy;

pub const MAX_SEARCH_MATCHES: usize = 10_000;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SearchMatch {
    pub start: Point,
    pub end: Point,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MatchHighlight {
    None,
    Match,
    Active,
}

#[derive(Clone, Debug, Default)]
pub struct SearchState {
    pub open: bool,
    pub focused: bool,
    pub query: String,
    pub case_sensitive: bool,
    pub use_regex: bool,
    pub error: Option<String>,
    pub matches: Vec<SearchMatch>,
    pub active_index: Option<usize>,
}

impl SearchState {
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    pub fn open(&mut self) {
        self.open = true;
        self.focused = true;
    }

    pub fn close(&mut self) {
        self.open = false;
        self.focused = false;
    }

    pub fn clear_results(&mut self) {
        self.matches.clear();
        self.active_index = None;
        self.error = None;
    }

    /// Re-run search against `term`, preserving the nearest active match index when possible.
    pub fn refresh(&mut self, term: &Term<TermEventProxy>) {
        if self.query.is_empty() {
            self.clear_results();
            return;
        }
        match find_matches(term, &self.query, self.case_sensitive, self.use_regex) {
            Ok(matches) => {
                self.error = None;
                let prev_len = self.matches.len();
                self.matches = matches;
                if self.matches.is_empty() {
                    self.active_index = None;
                } else {
                    self.active_index = match self.active_index {
                        Some(idx) if idx < self.matches.len() && prev_len > 0 => Some(idx),
                        _ => Some(self.matches.len() - 1),
                    };
                }
            }
            Err(err) => {
                self.matches.clear();
                self.active_index = None;
                self.error = Some(err);
            }
        }
    }

    pub fn select_next(&mut self) -> Option<SearchMatch> {
        if self.matches.is_empty() {
            self.active_index = None;
            return None;
        }
        let next = match self.active_index {
            Some(i) => (i + 1) % self.matches.len(),
            None => 0,
        };
        self.active_index = Some(next);
        Some(self.matches[next])
    }

    pub fn select_prev(&mut self) -> Option<SearchMatch> {
        if self.matches.is_empty() {
            self.active_index = None;
            return None;
        }
        let prev = match self.active_index {
            Some(0) | None => self.matches.len() - 1,
            Some(i) => i - 1,
        };
        self.active_index = Some(prev);
        Some(self.matches[prev])
    }

    #[must_use]
    pub fn active_match(&self) -> Option<SearchMatch> {
        self.active_index.and_then(|i| self.matches.get(i).copied())
    }

    #[must_use]
    pub fn status_label(&self) -> String {
        if self.error.is_some() {
            return "Invalid".to_owned();
        }
        if self.query.is_empty() {
            return String::new();
        }
        if self.matches.is_empty() {
            return "0/0".to_owned();
        }
        let active = self.active_index.map_or(0, |i| i + 1);
        let cap_suffix = if self.matches.len() >= MAX_SEARCH_MATCHES {
            "+"
        } else {
            ""
        };
        format!("{active}/{}{cap_suffix}", self.matches.len())
    }
}

/// Snapshot passed to `TerminalElement` for zero-lock highlight lookup during layout.
#[derive(Clone, Debug)]
pub struct SearchHighlights {
    pub matches: Vec<SearchMatch>,
    pub active_index: Option<usize>,
}

impl SearchHighlights {
    #[must_use]
    pub fn from_state(state: &SearchState) -> Option<Self> {
        if !state.open || state.matches.is_empty() {
            return None;
        }
        Some(Self {
            matches: state.matches.clone(),
            active_index: state.active_index,
        })
    }

    #[must_use]
    pub fn cursor(&self) -> SearchHighlightCursor<'_> {
        SearchHighlightCursor {
            matches: &self.matches,
            active_index: self.active_index,
            next_idx: 0,
        }
    }
}

/// Amortized O(1) cursor over sorted `SearchMatch` ranges in row-major grid order.
pub struct SearchHighlightCursor<'a> {
    matches: &'a [SearchMatch],
    active_index: Option<usize>,
    next_idx: usize,
}

impl SearchHighlightCursor<'_> {
    pub fn seek_to(&mut self, point: Point) {
        self.next_idx = self.matches.partition_point(|m| m.end < point);
    }

    pub fn highlight_at(&mut self, point: Point) -> MatchHighlight {
        while let Some(m) = self.matches.get(self.next_idx) {
            if m.end < point {
                self.next_idx += 1;
                continue;
            }
            if point < m.start {
                return MatchHighlight::None;
            }
            return if self.active_index == Some(self.next_idx) {
                MatchHighlight::Active
            } else {
                MatchHighlight::Match
            };
        }
        MatchHighlight::None
    }
}

/// Search across scrollback and viewport, joining soft-wrapped lines.
pub fn find_matches(
    term: &Term<TermEventProxy>,
    query: &str,
    case_sensitive: bool,
    use_regex: bool,
) -> Result<Vec<SearchMatch>, String> {
    if query.is_empty() {
        return Ok(Vec::new());
    }
    let pattern = if use_regex {
        query.to_owned()
    } else {
        regex::escape(query)
    };
    let regex = RegexBuilder::new(&pattern)
        .case_insensitive(!case_sensitive)
        .size_limit(2 * 1024 * 1024)
        .build()
        .map_err(|e| e.to_string())?;

    let grid = term.grid();
    let cols = term.columns();
    if cols == 0 {
        return Ok(Vec::new());
    }
    let top = grid.topmost_line().0;
    let bottom = grid.bottommost_line().0;

    let mut matches = Vec::new();
    let mut line_text = String::with_capacity(cols * 2);
    let mut byte_points: Vec<(usize, Point)> = Vec::with_capacity(cols * 2);
    let mut row = top;

    while row <= bottom {
        line_text.clear();
        byte_points.clear();

        loop {
            let line = Line(row);
            let grid_row = &grid[line];
            let wrapped = grid_row[Column(cols - 1)].flags.contains(Flags::WRAPLINE);

            // For non-wrapped lines, trim trailing empty spaces so `$` matches text end.
            let mut row_end = cols;
            if !wrapped {
                while row_end > 0 {
                    let cell = &grid_row[Column(row_end - 1)];
                    if cell.c == ' '
                        && cell.extra.is_none()
                        && !cell
                            .flags
                            .intersects(Flags::WIDE_CHAR_SPACER | Flags::LEADING_WIDE_CHAR_SPACER)
                    {
                        row_end -= 1;
                    } else {
                        break;
                    }
                }
            }

            for col in 0..row_end {
                let cell = &grid_row[Column(col)];
                if cell
                    .flags
                    .intersects(Flags::WIDE_CHAR_SPACER | Flags::LEADING_WIDE_CHAR_SPACER)
                {
                    continue;
                }
                let byte_off = line_text.len();
                let ch = if cell.c == '\t' { ' ' } else { cell.c };
                line_text.push(ch);
                byte_points.push((byte_off, Point::new(line, Column(col))));
                if let Some(zw) = cell.zerowidth() {
                    for &z in zw {
                        line_text.push(z);
                    }
                }
            }

            row += 1;
            if !wrapped || row > bottom {
                break;
            }
        }

        if line_text.is_empty() {
            continue;
        }

        for m in regex.find_iter(&line_text) {
            if m.start() == m.end() {
                continue;
            }
            let start_idx = byte_points.partition_point(|&(off, _)| off < m.start());
            let end_idx = byte_points
                .partition_point(|&(off, _)| off < m.end())
                .saturating_sub(1);
            if let (Some(&(_, start)), Some(&(_, end))) =
                (byte_points.get(start_idx), byte_points.get(end_idx))
            {
                matches.push(SearchMatch { start, end });
                if matches.len() >= MAX_SEARCH_MATCHES {
                    return Ok(matches);
                }
            }
        }
    }

    Ok(matches)
}

/// Scroll the terminal display so `target` sits comfortably inside the viewport.
pub fn scroll_to_match(term: &mut Term<TermEventProxy>, target: SearchMatch) {
    let screen_lines = term.screen_lines() as i32;
    let offset = term.grid().display_offset() as i32;
    let view_top = -offset;
    let view_bottom = view_top + screen_lines - 1;
    let line = target.start.line.0;
    if line >= view_top && line <= view_bottom {
        return;
    }
    let history = term.grid().history_size() as i32;
    let desired_offset = (-line + screen_lines / 2).clamp(0, history);
    let delta = desired_offset - offset;
    if delta != 0 {
        term.scroll_display(Scroll::Delta(delta));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::session::TerminalSession;

    #[test]
    fn finds_literal_regex_case_and_scrollback_matches() {
        let session = TerminalSession::headless(16, 4, 1_000);
        for i in 0..8 {
            session.feed_bytes(format!("Alpha line {i}\r\n").as_bytes());
        }
        session.feed_bytes(b"wrap_one_two_three_four\r\n");
        session.feed_bytes(b"alpha beta 42");

        let term = session.term();
        let guard = term.lock();

        // Case-insensitive literal across scrollback.
        let ci = find_matches(&guard, "alpha", false, false).expect("valid search");
        assert_eq!(ci.len(), 9);

        // Case-sensitive literal.
        let cs = find_matches(&guard, "alpha", true, false).expect("valid search");
        assert_eq!(cs.len(), 1);

        // Regex across soft-wrapped line (16 cols wraps "wrap_one_two_three_four").
        let rx = find_matches(&guard, r"one_two_three", true, true).expect("valid regex");
        assert_eq!(rx.len(), 1);
        assert!(rx[0].end.line > rx[0].start.line);

        // Invalid regex reports an error instead of panicking.
        assert!(find_matches(&guard, "[unclosed", false, true).is_err());
    }

    #[test]
    fn scroll_to_match_brings_scrollback_match_into_view() {
        let session = TerminalSession::headless(20, 4, 1_000);
        for i in 0..12 {
            session.feed_bytes(format!("row-{i}\r\n").as_bytes());
        }
        let term = session.term();
        let mut guard = term.lock();
        let matches = find_matches(&guard, "row-1", true, false).expect("valid search");
        assert_eq!(matches.len(), 3); // row-1, row-10, row-11
        scroll_to_match(&mut guard, matches[0]);
        let offset = guard.grid().display_offset() as i32;
        let line = matches[0].start.line.0;
        let screen = guard.screen_lines() as i32;
        assert!(line >= -offset && line < -offset + screen);
    }
}
