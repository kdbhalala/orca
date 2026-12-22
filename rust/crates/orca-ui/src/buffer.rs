//! Shared rope-backed text buffer with undo/redo and Unicode grapheme/word stepping.
//! Reused by both `TextField` (`orca-ui`) and `Editor` (`orca-editor`).

use std::ops::Range;
use std::time::{Duration, Instant};

mod lines;
pub use lines::Indent;

use ropey::Rope;
use unicode_segmentation::UnicodeSegmentation;

pub const MAX_SINGLE_LINE_PASTE_BYTES: usize = 64 * 1024;
pub const MAX_MULTILINE_PASTE_BYTES: usize = 1024 * 1024;
/// Typing pause that starts a new undo group.
pub const UNDO_GROUP_PAUSE: Duration = Duration::from_millis(800);
/// Every line break `ropey` splits on.
const LINE_BREAKS: [char; 7] = [
    '\n', '\r', '\u{b}', '\u{c}', '\u{85}', '\u{2028}', '\u{2029}',
];

#[derive(Clone)]
pub struct BufferState {
    pub text: Rope,
    /// Sorted and disjoint.
    pub selections: Vec<Range<usize>>,
    /// Which selections have the caret at their start; missing entries mean the end.
    reversed: Vec<bool>,
    pub revision: u64,
}

pub struct Buffer {
    pub state: BufferState,
    undo: Vec<BufferState>,
    redo: Vec<BufferState>,
    next: u64,
    grouping: bool,
    deleting: Option<bool>,
    last_typed: Option<Instant>,
    /// State before the current IME composition.
    preedit: Option<BufferState>,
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
            reversed: Vec::new(),
            revision: 0,
        };
        Self {
            saved: state.clone(),
            state,
            undo: Vec::new(),
            redo: Vec::new(),
            next: 0,
            grouping: false,
            deleting: None,
            last_typed: None,
            preedit: None,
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
        self.preedit = None;
    }

    /// Replaces the text and resets undo history (for syncing external values).
    pub fn reset_text(&mut self, text: &str) {
        let len = text.chars().count();
        self.state = BufferState {
            text: Rope::from_str(text),
            selections: std::iter::once(len..len).collect(),
            reversed: Vec::new(),
            revision: self.next.wrapping_add(1),
        };
        self.next = self.state.revision;
        self.saved = self.state.clone();
        self.clear_history();
    }

    /// Drops text and undo/redo history.
    pub fn clear(&mut self) {
        self.state = BufferState {
            text: Rope::new(),
            selections: std::iter::once(0..0).collect(),
            reversed: Vec::new(),
            revision: 0,
        };
        self.saved = self.state.clone();
        self.clear_history();
    }

    pub fn select_one(&mut self, range: Range<usize>) {
        self.select(std::iter::once(range).collect());
    }

    pub fn select(&mut self, ranges: Vec<Range<usize>>) {
        if ranges.iter().all(|r| r.start <= r.end) {
            self.select_cursors(ranges.into_iter().map(|r| (r.start, r.end)).collect());
        }
    }

    /// Selects `(anchor, caret)` pairs, merging overlaps. Out-of-range input is ignored.
    pub fn select_cursors(&mut self, cursors: Vec<(usize, usize)>) {
        let before = self.state.selections.clone();
        self.place(cursors);
        if self.state.selections != before {
            self.grouping = false;
        }
    }

    /// Moves the carets an edit left behind, without ending its undo group.
    fn place(&mut self, mut cursors: Vec<(usize, usize)>) {
        let len = self.text().len_chars();
        if cursors.is_empty() || cursors.iter().any(|&(a, h)| a.max(h) > len) {
            return;
        }
        cursors.sort_by_key(|&(a, h)| (a.min(h), a.max(h)));
        let mut selections: Vec<Range<usize>> = Vec::new();
        let mut reversed = Vec::new();
        for (anchor, head) in cursors {
            let r = anchor.min(head)..anchor.max(head);
            if let Some(last) = selections.last_mut()
                && (r.start < last.end || r.start == last.start)
            {
                last.end = last.end.max(r.end);
            } else {
                reversed.push(head < anchor);
                selections.push(r);
            }
        }
        self.state.selections = selections;
        self.state.reversed = reversed;
    }

    /// `(anchor, caret)` for every selection.
    #[must_use]
    pub fn cursors(&self) -> Vec<(usize, usize)> {
        let back = &self.state.reversed;
        self.state
            .selections
            .iter()
            .enumerate()
            .map(|(i, r)| {
                if back.get(i) == Some(&true) {
                    (r.end, r.start)
                } else {
                    (r.start, r.end)
                }
            })
            .collect()
    }

    /// Replaces sorted, disjoint ranges as one edit and carries the carets along.
    /// `group` joins it to the previous grouped edit's undo step.
    pub fn apply(&mut self, edits: &[(Range<usize>, String)], group: bool) {
        if edits.iter().all(|(r, s)| r.is_empty() && s.is_empty()) {
            return;
        }
        if !group || !self.grouping || self.deleting.is_some() {
            self.undo.push(self.state.clone());
        }
        self.deleting = None;
        self.grouping = group;
        self.redo.clear();
        let cursors = self
            .cursors()
            .into_iter()
            .map(|(a, h)| (mapped(edits, a), mapped(edits, h)))
            .collect();
        self.splice(edits);
        self.place(cursors);
    }

    fn splice(&mut self, edits: &[(Range<usize>, String)]) {
        for (r, s) in edits.iter().rev() {
            self.state.text.remove(r.clone());
            self.state.text.insert(r.start, s);
        }
        self.next += 1;
        self.state.revision = self.next;
    }

    /// Puts `texts[i % len]` over the i-th selection, leaving a caret after each.
    fn replacements(&self, texts: &[&str]) -> Vec<(Range<usize>, String)> {
        self.state
            .selections
            .iter()
            .zip(texts.iter().cycle())
            .map(|(r, s)| {
                let s = s.replace("\r\n", "\n").replace('\n', self.newline);
                (r.clone(), s)
            })
            .collect()
    }

    fn collapse_to_end(&mut self) {
        let ends = self.state.selections.iter().map(|r| (r.end, r.end));
        self.place(ends.collect());
    }

    pub fn insert(&mut self, s: &str, group: bool) {
        self.insert_each(&[s], group);
    }

    /// Like `insert`, with the i-th text going to the i-th selection (multi-caret paste).
    pub fn insert_each(&mut self, texts: &[&str], group: bool) {
        let edits = self.replacements(texts);
        // Selecting the replaced text first leaves each caret after its insertion.
        self.apply(&edits, group);
        self.collapse_to_end();
    }

    pub fn delete_ranges(&mut self, ranges: Vec<Range<usize>>, direction: Option<bool>) {
        let mut edits: Vec<(Range<usize>, String)> = Vec::new();
        for r in ranges.into_iter().filter(|r| !r.is_empty()) {
            if let Some((last, _)) = edits.last_mut()
                && last.end >= r.start
            {
                last.end = last.end.max(r.end);
            } else {
                edits.push((r, String::new()));
            }
        }
        if edits.is_empty() {
            return;
        }
        self.grouping &= self.deleting == direction
            && self
                .last_typed
                .is_some_and(|t| t.elapsed() <= UNDO_GROUP_PAUSE);
        self.deleting = None;
        self.apply(&edits, direction.is_some());
        self.deleting = direction;
        self.last_typed = Some(Instant::now());
    }

    pub fn type_code(&mut self, s: &str) {
        let close = match s {
            "<" => ">",
            "(" => ")",
            "[" => "]",
            "{" => "}",
            "\"" | "'" | "`" => s,
            _ => "",
        };
        if close.is_empty() && !matches!(s, ")" | "]" | "}" | ">") {
            return self.type_text(s);
        }
        let mut edits = Vec::new();
        let mut cursors = Vec::new();
        let mut delta = 0;
        for (a, h) in self.cursors() {
            let r = a.min(h)..a.max(h);
            let next = self.text().get_char(r.end);
            let quote = close == s;
            if r.is_empty() && (quote || close.is_empty()) && next.is_some_and(|c| s.starts_with(c))
            {
                cursors.push((h + delta + 1, h + delta + 1));
                continue;
            }
            if close.is_empty()
                || (r.is_empty()
                    && (next.is_some_and(|c| !c.is_whitespace() && !";:.,=)}]>".contains(c))
                        || (quote
                            && h > 0
                            && (self.text().char(h - 1).is_alphanumeric()
                                || self.text().char(h - 1) == '\\'))))
            {
                return self.type_text(s);
            }
            let value = format!("{s}{}{close}", self.text().slice(r.clone()));
            edits.push((r, value));
            cursors.push((a + delta + 1, h + delta + 1));
            delta += 2;
        }
        self.apply(&edits, false);
        self.select_cursors(cursors);
    }

    /// Keyboard input: consecutive letters of a word share one undo step.
    pub fn type_text(&mut self, s: &str) {
        let breaks = s.chars().any(char::is_whitespace);
        let single = s.chars().count() == 1;
        let paused = self
            .last_typed
            .is_some_and(|t| t.elapsed() > UNDO_GROUP_PAUSE);
        if paused || breaks || !single {
            self.grouping = false;
        }
        self.insert(s, single && !breaks);
        self.last_typed = Some(Instant::now());
    }

    #[cfg(test)]
    pub(crate) fn expire_typing_pause(&mut self) {
        self.last_typed = Instant::now().checked_sub(UNDO_GROUP_PAUSE * 2);
    }

    #[must_use]
    pub fn composing(&self) -> bool {
        self.preedit.is_some()
    }

    /// Shows IME preedit text over every selection, without an undo step.
    pub fn compose(&mut self, s: &str) {
        match &self.preedit {
            Some(before) => self.state = before.clone(),
            None => self.preedit = Some(self.state.clone()),
        }
        let edits = self.replacements(&[s]);
        let cursors = self
            .state
            .selections
            .iter()
            .map(|r| (mapped(&edits, r.end), mapped(&edits, r.end)))
            .collect();
        self.splice(&edits);
        self.place(cursors);
    }

    /// Drops the preedit text.
    pub fn cancel_compose(&mut self) {
        if let Some(before) = self.preedit.take() {
            self.state = before;
        }
    }

    /// Commits `s` in place of the preedit text as one undo step.
    pub fn commit_compose(&mut self, s: &str) {
        self.cancel_compose();
        self.grouping = false;
        self.insert(s, false);
    }

    /// Keeps the preedit text as typed.
    pub fn end_compose(&mut self) {
        if let Some(before) = self.preedit.take() {
            self.undo.push(before);
            self.redo.clear();
            self.grouping = false;
        }
    }

    pub fn undo(&mut self) -> bool {
        self.grouping = false;
        self.preedit = None;
        if let Some(s) = self.undo.pop() {
            self.redo.push(std::mem::replace(&mut self.state, s));
            true
        } else {
            false
        }
    }

    pub fn redo(&mut self) -> bool {
        self.grouping = false;
        self.preedit = None;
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
        let index = if right { pos } else { pos - 1 };
        if (index == 0 || rope.char(index - 1).is_ascii())
            && rope.char(index).is_ascii_graphic()
            && rope.get_char(index + 1).is_none_or(|next| next.is_ascii())
        {
            return if right { pos + 1 } else { pos - 1 };
        }
        let line = rope.char_to_line(index);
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
        let mut end = start + rope.line(line).len_chars();
        while end > start && LINE_BREAKS.contains(&rope.char(end - 1)) {
            end -= 1;
        }
        (start, end)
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

/// Where `pos` lands after `edits`; an insertion at `pos` pushes it forward.
fn mapped(edits: &[(Range<usize>, String)], pos: usize) -> usize {
    let mut delta = 0isize;
    for (r, s) in edits {
        let len = s.chars().count();
        if r.end <= pos {
            delta += len as isize - r.len() as isize;
        } else if r.start < pos {
            return (r.start + len.min(pos - r.start)).saturating_add_signed(delta);
        } else {
            break;
        }
    }
    pos.saturating_add_signed(delta)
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
    fn clear_drops_text_and_history() {
        let mut b = Buffer::new("secret");
        b.select_one(6..6);
        b.insert("-more", false);
        b.clear();
        assert_eq!(b.text().to_string(), "");
        assert!(!b.undo());
        assert!(!b.redo());
    }
}

#[cfg(test)]
mod code_edits {
    use super::*;
    #[test]
    fn pairs_and_delete_history() {
        let mut b = Buffer::new("abc");
        b.select_one(0..3);
        b.type_code("(");
        assert_eq!(b.text().to_string(), "(abc)");
        b.select_one(4..4);
        b.type_code(")");
        assert_eq!(b.cursors(), [(5, 5)]);
        b.delete_ranges(std::iter::once(4..5).collect(), Some(false));
        b.delete_ranges(std::iter::once(3..4).collect(), Some(false));
        assert_eq!(b.text().to_string(), "(ab");
        assert!(b.undo());
        assert_eq!(b.cursors(), [(5, 5)]);
        assert_eq!(b.text().to_string(), "(abc)");
        b.select_one(1..1);
        for _ in 0..2 {
            b.delete_ranges(std::iter::once(1..2).collect(), Some(true));
        }
        assert_eq!(b.text().to_string(), "(c)");
        assert!(b.undo());
        assert_eq!(b.cursors(), [(1, 1)]);
        assert_eq!(b.text().to_string(), "(abc)");
    }
    #[test]
    fn edit_beyond_draw_limit() {
        let original = "a".repeat(1 << 20);
        let mut b = Buffer::new(&original);
        b.select_one(900000..900001);
        b.type_code("x");
        let mut expected = original.into_bytes();
        expected[900000] = b'x';
        assert_eq!(b.encode(&b.state), expected);
    }
}
