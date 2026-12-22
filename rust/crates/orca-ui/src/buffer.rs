//! Shared rope-backed text buffer with undo/redo and Unicode grapheme/word stepping.
//! Reused by both `TextField` (`orca-ui`) and `Editor` (`orca-editor`).

use std::ops::Range;

use ropey::Rope;
use unicode_segmentation::UnicodeSegmentation;

pub const MAX_SINGLE_LINE_PASTE_BYTES: usize = 64 * 1024;
pub const MAX_MULTILINE_PASTE_BYTES: usize = 1024 * 1024;

#[derive(Clone)]
pub struct BufferState {
    pub text: Rope,
    pub selections: Vec<Range<usize>>,
    pub revision: u64,
}

pub struct Buffer {
    pub state: BufferState,
    undo: Vec<BufferState>,
    redo: Vec<BufferState>,
    next: u64,
    grouping: bool,
    bom: bool,
    newline: &'static str,
    pub saved: BufferState,
}

impl Default for Buffer {
    fn default() -> Self {
        Self::new("")
    }
}

impl Buffer {
    #[must_use]
    pub fn new(initial: &str) -> Self {
        let newline = if initial
            .split_once('\n')
            .is_some_and(|(a, _)| a.ends_with('\r'))
        {
            "\r\n"
        } else {
            "\n"
        };
        let state = BufferState {
            text: Rope::from_str(initial),
            selections: std::iter::once(0..0).collect(),
            revision: 0,
        };
        Self {
            saved: state.clone(),
            state,
            undo: Vec::new(),
            redo: Vec::new(),
            next: 0,
            grouping: false,
            bom: false,
            newline,
        }
    }

    pub fn load(bytes: &[u8]) -> std::io::Result<Self> {
        let bom = bytes.starts_with(b"\xef\xbb\xbf");
        let s = std::str::from_utf8(&bytes[usize::from(bom) * 3..]).map_err(|_| {
            std::io::Error::new(
                std::io::ErrorKind::InvalidData,
                "Cannot edit non-UTF-8 files",
            )
        })?;
        if s.contains('\0') {
            return Err(std::io::Error::new(
                std::io::ErrorKind::InvalidData,
                "Cannot edit binary files",
            ));
        }
        let mut buf = Self::new(s);
        buf.bom = bom;
        Ok(buf)
    }

    #[must_use]
    pub fn text(&self) -> &Rope {
        &self.state.text
    }

    #[must_use]
    pub fn dirty(&self) -> bool {
        self.saved.revision != self.state.revision
    }

    pub fn break_undo_group(&mut self) {
        self.grouping = false;
    }

    pub fn clear_history(&mut self) {
        self.undo.clear();
        self.redo.clear();
        self.grouping = false;
    }

    /// Replaces the text and resets undo history (for syncing external values).
    pub fn reset_text(&mut self, text: &str) {
        let len = text.chars().count();
        self.state = BufferState {
            text: Rope::from_str(text),
            selections: std::iter::once(len..len).collect(),
            revision: self.next.wrapping_add(1),
        };
        self.next = self.state.revision;
        self.saved = self.state.clone();
        self.undo.clear();
        self.redo.clear();
        self.grouping = false;
    }

    /// Drops text and undo/redo history, overwriting owned string/chunk storage on best effort.
    pub fn zeroize_and_clear(&mut self) {
        fn clear_state(state: &mut BufferState) {
            let n = state.text.len_bytes();
            if n > 0 {
                let blanks = "\0".repeat(n.min(4096));
                let mut left = state.text.len_chars();
                state.text.remove(0..left);
                while left > 0 {
                    let chunk = left.min(blanks.len());
                    state.text.insert(0, &blanks[..chunk]);
                    left -= chunk;
                }
                state.text.remove(0..state.text.len_chars());
            }
            state.selections.clear();
            state.selections.push(0..0);
            state.revision = 0;
        }
        clear_state(&mut self.state);
        clear_state(&mut self.saved);
        for s in &mut self.undo {
            clear_state(s);
        }
        for s in &mut self.redo {
            clear_state(s);
        }
        self.undo.clear();
        self.redo.clear();
        self.grouping = false;
    }

    pub fn select_one(&mut self, range: Range<usize>) {
        self.select(std::iter::once(range).collect());
    }

    pub fn select(&mut self, mut ranges: Vec<Range<usize>>) {
        ranges.sort_by_key(|r| r.start);
        let mut out: Vec<Range<usize>> = Vec::new();
        for r in ranges {
            if r.start > r.end || r.end > self.text().len_chars() {
                return;
            }
            if let Some(last) = out.last_mut()
                && (r.start < last.end || r.start == last.start)
            {
                last.end = last.end.max(r.end);
            } else {
                out.push(r);
            }
        }
        if !out.is_empty() {
            self.grouping = false;
            self.state.selections = out;
        }
    }

    pub fn insert(&mut self, s: &str, group: bool) {
        if s.is_empty() && self.state.selections.iter().all(Range::is_empty) {
            return;
        }
        let s = s.replace("\r\n", "\n").replace('\n', self.newline);
        if !group || !self.grouping {
            self.undo.push(self.state.clone());
        }
        self.grouping = group;
        self.redo.clear();
        self.next += 1;
        self.state.revision = self.next;
        let mut offset = 0isize;
        for r in &mut self.state.selections {
            let start = r.start.saturating_add_signed(offset);
            self.state.text.remove(start..start + r.len());
            self.state.text.insert(start, &s);
            let end = start + s.chars().count();
            offset = end as isize - r.end as isize;
            *r = end..end;
        }
    }

    /// Inserts without recording undo history (for IME preedit updates or cleared state).
    pub fn replace_no_undo(&mut self, range: Range<usize>, s: &str) {
        let len = self.state.text.len_chars();
        let start = range.start.min(len);
        let end = range.end.min(len).max(start);
        self.state.text.remove(start..end);
        self.state.text.insert(start, s);
        let next = start + s.chars().count();
        self.state.selections = std::iter::once(next..next).collect();
        self.next += 1;
        self.state.revision = self.next;
    }

    pub fn undo(&mut self) -> bool {
        self.grouping = false;
        if let Some(s) = self.undo.pop() {
            self.redo.push(std::mem::replace(&mut self.state, s));
            true
        } else {
            false
        }
    }

    pub fn redo(&mut self) -> bool {
        self.grouping = false;
        if let Some(s) = self.redo.pop() {
            self.undo.push(std::mem::replace(&mut self.state, s));
            true
        } else {
            false
        }
    }

    /// Steps one extended Unicode grapheme cluster left or right, keeping CRLF indivisible.
    #[must_use]
    pub fn step(&self, pos: usize, right: bool) -> usize {
        let rope = self.text();
        let pos = pos.min(rope.len_chars());
        if (!right && pos == 0) || (right && pos == rope.len_chars()) {
            return pos;
        }
        let line = rope.char_to_line(if right { pos } else { pos - 1 });
        let start = rope.line_to_char(line);
        let s = rope.line(line).to_string();
        let i = rope.char_to_byte(pos) - rope.char_to_byte(start);
        if right {
            pos + s[i..]
                .graphemes(true)
                .next()
                .map_or(0, |g| g.chars().count())
        } else {
            pos - s[..i]
                .graphemes(true)
                .next_back()
                .map_or(0, |g| g.chars().count())
        }
    }

    fn classify_grapheme(&self, start: usize, end: usize) -> u8 {
        let rope = self.text();
        let mut saw_space = false;
        for i in start..end {
            let c = rope.char(i);
            if c.is_alphanumeric() || c == '_' {
                return 1;
            }
            if c.is_whitespace() {
                saw_space = true;
            }
        }
        if saw_space { 0 } else { 2 }
    }

    /// Steps one word boundary left or right, crossing line breaks and grouping word/punctuation runs.
    #[must_use]
    pub fn step_word(&self, pos: usize, right: bool) -> usize {
        let len = self.text().len_chars();
        let mut cur = pos.min(len);
        if (!right && cur == 0) || (right && cur == len) {
            return cur;
        }
        if right {
            // Skip leading whitespace, then consume one class run (word or punctuation).
            while cur < len {
                let next = self.step(cur, true);
                if next == cur || self.classify_grapheme(cur, next) != 0 {
                    break;
                }
                cur = next;
            }
            if cur >= len {
                return len;
            }
            let first_next = self.step(cur, true);
            let kind = self.classify_grapheme(cur, first_next);
            cur = first_next;
            while cur < len {
                let next = self.step(cur, true);
                if next == cur || self.classify_grapheme(cur, next) != kind {
                    break;
                }
                cur = next;
            }
            cur
        } else {
            // Skip trailing whitespace, then consume one class run backward.
            while cur > 0 {
                let prev = self.step(cur, false);
                if prev == cur || self.classify_grapheme(prev, cur) != 0 {
                    break;
                }
                cur = prev;
            }
            if cur == 0 {
                return 0;
            }
            let first_prev = self.step(cur, false);
            let kind = self.classify_grapheme(first_prev, cur);
            cur = first_prev;
            while cur > 0 {
                let prev = self.step(cur, false);
                if prev == cur || self.classify_grapheme(prev, cur) != kind {
                    break;
                }
                cur = prev;
            }
            cur
        }
    }

    /// Returns the char range of the word or punctuation run around `pos` (for double click).
    #[must_use]
    pub fn word_range_at(&self, pos: usize) -> Range<usize> {
        let len = self.text().len_chars();
        if len == 0 {
            return 0..0;
        }
        let p = pos.min(len.saturating_sub(1));
        // Snap `p` to its grapheme start.
        let grapheme_start = {
            let next = self.step(p, true);
            self.step(next, false)
        };
        let grapheme_end = self.step(grapheme_start, true);
        let kind = self.classify_grapheme(grapheme_start, grapheme_end);
        let mut start = grapheme_start;
        while start > 0 {
            let prev = self.step(start, false);
            if prev == start || self.classify_grapheme(prev, start) != kind {
                break;
            }
            start = prev;
        }
        let mut end = grapheme_end;
        while end < len {
            let next = self.step(end, true);
            if next == end || self.classify_grapheme(end, next) != kind {
                break;
            }
            end = next;
        }
        start..end
    }

    /// Returns `(line_start, line_end_without_newline)` in char indices for the line containing `pos`.
    #[must_use]
    pub fn line_bounds_at(&self, pos: usize) -> (usize, usize) {
        let rope = self.text();
        let pos = pos.min(rope.len_chars());
        let line = rope.char_to_line(pos);
        let start = rope.line_to_char(line);
        let content_len = rope
            .line(line)
            .to_string()
            .trim_end_matches(['\r', '\n'])
            .chars()
            .count();
        (start, start + content_len)
    }

    #[must_use]
    pub fn encode(&self, state: &BufferState) -> Vec<u8> {
        let mut out = Vec::with_capacity(state.text.len_bytes() + 3);
        if self.bom {
            out.extend_from_slice(b"\xef\xbb\xbf");
        }
        for c in state.text.chunks() {
            out.extend_from_slice(c.as_bytes());
        }
        out
    }

    #[must_use]
    pub fn bytes(&self) -> Vec<u8> {
        self.encode(&self.state)
    }

    #[must_use]
    pub fn original(&self) -> Vec<u8> {
        self.encode(&self.saved)
    }

    pub fn begin_save(&mut self) -> BufferState {
        self.grouping = false;
        self.state.clone()
    }
}

/// Sanitizes and byte-bounds inserted/pasted text on a grapheme boundary.
/// Single-line removes line breaks and control chars; multi-line normalizes CRLF and keeps `\n` / `\t`.
#[must_use]
pub fn sanitize_input(text: &str, multiline: bool, max_bytes: usize) -> String {
    let normalized = if multiline {
        text.replace("\r\n", "\n").replace('\r', "\n")
    } else {
        text.to_owned()
    };
    let filtered: String = normalized
        .chars()
        .filter(|c| !c.is_control() || (multiline && matches!(c, '\n' | '\t')))
        .collect();
    if filtered.len() <= max_bytes {
        return filtered;
    }
    let mut end = 0;
    for g in filtered.graphemes(true) {
        if end + g.len() > max_bytes {
            break;
        }
        end += g.len();
    }
    filtered[..end].to_owned()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn roundtrip() {
        let data = b"\xef\xbb\xbfline\r\nlast";
        let mut b = Buffer::load(data).unwrap();
        assert_eq!(b.bytes(), data);
        b.select(vec![0..0, 6..6]);
        b.insert("X", true);
        b.insert("Y", true);
        assert_eq!(b.bytes(), b"\xef\xbb\xbfXYline\r\nXYlast");
        b.undo();
        assert_eq!(b.bytes(), data);
        b.redo();
        assert_eq!(b.bytes(), b"\xef\xbb\xbfXYline\r\nXYlast");
        assert!(Buffer::load(b"\xff").is_err());
        assert!(Buffer::load(b"a\0").is_err());
    }

    #[test]
    fn grapheme_and_crlf_are_indivisible() {
        let mut b = Buffer::load("a\u{301}\r\n👩‍💻".as_bytes()).unwrap();
        assert_eq!(b.step(0, true), 2);
        assert_eq!(b.step(4, false), 2);
        assert_eq!(b.step(7, false), 4);
        b.select_one(7..7);
        b.insert("\nend", false);
        assert_eq!(b.bytes(), "a\u{301}\r\n👩‍💻\r\nend".as_bytes());
    }

    #[test]
    fn word_stepping_and_selection_handle_unicode_and_punctuation() {
        let b = Buffer::new("hello_world, a\u{301}b!  👩‍💻 foo");
        let s = b.text().to_string();
        let word_end = b.step_word(0, true);
        assert_eq!(s.chars().take(word_end).collect::<String>(), "hello_world");
        let punct_end = b.step_word(word_end, true);
        assert_eq!(
            s.chars()
                .skip(word_end)
                .take(punct_end - word_end)
                .collect::<String>(),
            ","
        );
        let next_word = b.step_word(punct_end, true);
        assert_eq!(
            s.chars()
                .skip(punct_end)
                .take(next_word - punct_end)
                .collect::<String>(),
            " a\u{301}b"
        );
        assert_eq!(b.step_word(word_end, false), 0);
        let range = b.word_range_at(3);
        assert_eq!(
            s.chars()
                .skip(range.start)
                .take(range.len())
                .collect::<String>(),
            "hello_world"
        );
    }

    #[test]
    fn sanitize_strips_controls_and_bounds_on_grapheme_boundary() {
        assert_eq!(
            sanitize_input("a\r\nb\tc\u{1b}[0m\u{7}", true, 64),
            "a\nb\tc[0m"
        );
        assert_eq!(
            sanitize_input("a\r\nb\tc\u{1b}[0m\u{7}", false, 64),
            "abc[0m"
        );
        let emoji = "👩‍💻";
        assert_eq!(sanitize_input(&format!("x{emoji}"), false, 5), "x");
        assert_eq!(
            sanitize_input(&format!("x{emoji}"), false, 1 + emoji.len()),
            format!("x{emoji}")
        );
    }

    #[test]
    fn zeroize_clears_text_and_history() {
        let mut b = Buffer::new("secret");
        b.select_one(6..6);
        b.insert("-more", false);
        b.zeroize_and_clear();
        assert_eq!(b.text().to_string(), "");
        assert!(!b.undo());
        assert!(!b.redo());
    }
}
