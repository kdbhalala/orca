//! Code editing on whole lines: indentation, comments, moving, copying and deleting.
//! Every operation covers all carets and is one undo step.

use std::ops::Range;

use super::{Buffer, mapped};

/// How a file indents. `width` is the columns of one level.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Indent {
    pub tabs: bool,
    pub width: usize,
}

impl Indent {
    /// Whitespace spanning `columns`.
    fn of(self, columns: usize) -> String {
        if self.tabs {
            "\t".repeat(columns / self.width) + &" ".repeat(columns % self.width)
        } else {
            " ".repeat(columns)
        }
    }

    fn columns(self, s: &str) -> usize {
        s.chars().fold(0, |n, c| {
            if c == '\t' {
                (n / self.width + 1) * self.width
            } else {
                n + 1
            }
        })
    }
}

fn leading(s: &str) -> &str {
    &s[..s.len() - s.trim_start_matches([' ', '\t']).len()]
}

impl Buffer {
    /// Guesses the file's indentation like Monaco's `detectIndentation` with `tabSize: 2`.
    #[must_use]
    pub fn detect_indent(&self) -> Indent {
        let (mut tabbed, mut spaced, mut previous) = (0usize, 0usize, 0usize);
        let mut deltas = [0usize; 9];
        for line in self.text().lines().take(10_000) {
            let head = line.chars().take_while(|c| *c == ' ' || *c == '\t');
            let (len, tab) = head.fold((0, false), |(n, tab), c| {
                (n + 1, tab || (n == 0 && c == '\t'))
            });
            if line.len_chars() <= len || line.char(len).is_whitespace() {
                continue;
            }
            if tab {
                tabbed += 1;
                continue;
            }
            spaced += usize::from(len > 1);
            let delta = len.abs_diff(previous);
            if (2..=8).contains(&delta) {
                deltas[delta] += 1;
            }
            previous = len;
        }
        let tabs = tabbed > spaced;
        let mut width = 2;
        for n in [4, 8, 3, 6] {
            if !tabs && deltas[n] > deltas[width] {
                width = n;
            }
        }
        Indent { tabs, width }
    }

    /// Line `line` without its line break.
    #[must_use]
    pub fn line_content(&self, line: usize) -> String {
        let (start, end) = self.line_bounds(line);
        self.text().slice(start..end).to_string()
    }

    /// Start and end (before the line break) of line `line`, clamped to the last one.
    #[must_use]
    pub fn line_bounds(&self, line: usize) -> (usize, usize) {
        let line = line.min(self.text().len_lines() - 1);
        self.line_bounds_at(self.text().line_to_char(line))
    }

    /// Lines the selections touch, sorted. `join` also merges runs that only neighbour.
    fn line_blocks(&self, join: bool) -> Vec<Range<usize>> {
        let rope = self.text();
        let mut blocks: Vec<Range<usize>> = Vec::new();
        for r in &self.state.selections {
            let first = rope.char_to_line(r.start);
            let mut last = rope.char_to_line(r.end);
            // A selection ending at column 0 leaves that line alone.
            if last > first && rope.line_to_char(last) == r.end {
                last -= 1;
            }
            match blocks.last_mut() {
                Some(b) if first < b.end + usize::from(join) => b.end = b.end.max(last + 1),
                _ => blocks.push(first..last + 1),
            }
        }
        blocks
    }

    /// Enter: each new line keeps the indentation of the one it splits.
    pub fn newline_keeping_indent(&mut self) {
        self.newline_code(
            Indent {
                tabs: false,
                width: 2,
            },
            false,
        );
    }
    pub fn newline_code(&mut self, indent: Indent, python: bool) {
        let texts: Vec<String> = self
            .state
            .selections
            .iter()
            .map(|r| {
                let line = self.text().char_to_line(r.start);
                let column = r.start - self.text().line_to_char(line);
                let head: String = self
                    .text()
                    .line(line)
                    .chars()
                    .take(column)
                    .take_while(|c| matches!(c, ' ' | '\t'))
                    .collect();
                let extra = r.start > 0 && matches!(self.text().char(r.start - 1), '{' | '[' | '(')
                    || (python && r.start > 0 && self.text().char(r.start - 1) == ':');
                format!(
                    "\n{head}{}",
                    if extra {
                        indent.of(indent.width)
                    } else {
                        String::new()
                    }
                )
            })
            .collect();
        let texts: Vec<&str> = texts.iter().map(String::as_str).collect();
        self.insert_each(&texts, false);
    }

    /// Tab: indents a multi-line selection, otherwise inserts up to the next stop.
    pub fn tab(&mut self, indent: Indent) {
        let rope = self.text();
        if self
            .state
            .selections
            .iter()
            .any(|r| rope.char_to_line(r.start) != rope.char_to_line(r.end))
        {
            return self.indent_lines(indent);
        }
        let texts: Vec<String> = self
            .state
            .selections
            .iter()
            .map(|r| {
                if indent.tabs {
                    return "\t".into();
                }
                let start = rope.line_to_char(rope.char_to_line(r.start));
                let column = indent.columns(&rope.slice(start..r.start).to_string());
                " ".repeat(indent.width - column % indent.width)
            })
            .collect();
        let texts: Vec<&str> = texts.iter().map(String::as_str).collect();
        self.insert_each(&texts, false);
    }

    pub fn indent_lines(&mut self, indent: Indent) {
        self.reindent(indent, |columns| {
            (columns / indent.width + 1) * indent.width
        });
    }

    pub fn outdent_lines(&mut self, indent: Indent) {
        self.reindent(indent, |columns| {
            columns.saturating_sub(1) / indent.width * indent.width
        });
    }

    fn reindent(&mut self, indent: Indent, to: impl Fn(usize) -> usize) {
        let mut edits = Vec::new();
        for line in self.line_blocks(true).into_iter().flatten() {
            let text = self.line_content(line);
            if text.is_empty() {
                continue;
            }
            let head = leading(&text);
            let new = indent.of(to(indent.columns(head)));
            let start = self.text().line_to_char(line);
            if new != head {
                edits.push((start..start + head.len(), new));
            }
        }
        // A selection that starts at column 0 keeps covering the new indentation.
        let rope = self.text();
        let pinned: Vec<Option<usize>> = self
            .state
            .selections
            .iter()
            .map(|r| {
                let line = rope.char_to_line(r.start);
                (!r.is_empty() && rope.line_to_char(line) == r.start).then_some(line)
            })
            .collect();
        self.apply(&edits, false);
        let cursors = self
            .cursors()
            .into_iter()
            .zip(pinned)
            .map(|((a, h), line)| {
                let Some(line) = line else { return (a, h) };
                let start = self.text().line_to_char(line);
                if a <= h { (start, h) } else { (a, start) }
            })
            .collect();
        self.place(cursors);
    }

    /// Adds or removes a line comment (`suffix` empty) or a per-line block comment.
    pub fn toggle_comment(&mut self, prefix: &str, suffix: &str) {
        let mut edits = Vec::new();
        // Carets at a line end stay before an added closing marker.
        let mut tails = Vec::new();
        for block in self.line_blocks(true) {
            let mut lines: Vec<(usize, String)> =
                block.map(|l| (l, self.line_content(l))).collect();
            if lines.iter().any(|(_, s)| !s.trim().is_empty()) {
                lines.retain(|(_, s)| !s.trim().is_empty());
            }
            let commented = lines.iter().all(|(_, s)| {
                let s = s.trim();
                s.len() >= prefix.len() + suffix.len()
                    && s.starts_with(prefix)
                    && s.ends_with(suffix)
            });
            let column = lines.iter().map(|(_, s)| leading(s).len()).min();
            for (line, text) in &lines {
                let start = self.text().line_to_char(*line);
                if commented {
                    // Indentation is ASCII, so its byte length is its char length.
                    let at = leading(text).len();
                    let after = &text[at + prefix.len()..];
                    let mut len = prefix.chars().count() + usize::from(after.starts_with(' '));
                    edits.push((start + at..start + at + len, String::new()));
                    if !suffix.is_empty() {
                        len += at;
                        let body = text.trim_end();
                        let head = &body[..body.len() - suffix.len()];
                        let head = head.strip_suffix(' ').unwrap_or(head);
                        let from = head.chars().count().max(len);
                        edits.push((start + from..start + body.chars().count(), String::new()));
                    }
                } else {
                    let at = start + column.unwrap_or(0);
                    edits.push((at..at, format!("{prefix} ")));
                    if !suffix.is_empty() {
                        let end = start + text.chars().count();
                        edits.push((end..end, format!(" {suffix}")));
                        tails.push(end);
                    }
                }
            }
        }
        let keep = |p| {
            let back = if tails.contains(&p) {
                suffix.chars().count() + 1
            } else {
                0
            };
            mapped(&edits, p) - back
        };
        let cursors = self
            .cursors()
            .into_iter()
            .map(|(a, h)| (keep(a), keep(h)))
            .collect();
        self.apply(&edits, false);
        self.place(cursors);
    }

    /// Alt-Up/Down: swaps each block with the line beyond it, keeping each line break in place.
    pub fn move_lines(&mut self, down: bool) {
        let last = self.text().len_lines() - 1;
        let mut edits = Vec::new();
        let mut shifts = Vec::new();
        for block in self.line_blocks(true) {
            if (down && block.end > last) || (!down && block.start == 0) {
                continue;
            }
            let (start, _) = self.line_bounds(block.start);
            let (_, end) = self.line_bounds(block.end - 1);
            let (other_start, other_end) =
                self.line_bounds(if down { block.end } else { block.start - 1 });
            let slice = |a, b| self.text().slice(a..b).to_string();
            let (moved, other) = (slice(start, end), slice(other_start, other_end));
            if down {
                let shift = (other_end - end) as isize;
                shifts.push((start..=end, shift));
                edits.push((start..other_end, other + &slice(end, other_start) + &moved));
            } else {
                let shift = -((start - other_start) as isize);
                shifts.push((start..=end, shift));
                edits.push((other_start..end, moved + &slice(other_end, start) + &other));
            }
        }
        if edits.is_empty() {
            return;
        }
        let cursors: Vec<(usize, usize)> = self
            .cursors()
            .into_iter()
            .map(|(a, h)| {
                let shift = shifts
                    .iter()
                    .find(|(r, _)| r.contains(&a.min(h)))
                    .map_or(0, |(_, s)| *s);
                (
                    a.saturating_add_signed(shift),
                    h.saturating_add_signed(shift),
                )
            })
            .collect();
        self.apply(&edits, false);
        self.place_clamped(cursors);
    }

    /// Shift-Alt-Up/Down: duplicates each block; the carets end on the lower or upper copy.
    pub fn copy_lines(&mut self, down: bool) {
        let mut edits = Vec::new();
        let mut copies = Vec::new();
        let mut added = 0;
        for block in self.line_blocks(false) {
            let (start, _) = self.line_bounds(block.start);
            let (_, end) = self.line_bounds(block.end - 1);
            let text = format!("{}{}", self.newline, self.text().slice(start..end));
            let len = text.chars().count();
            edits.push((end..end, text));
            copies.push((start, added, len));
            added += len;
        }
        let cursors = self
            .cursors()
            .into_iter()
            .map(|(a, h)| {
                let shift = copies
                    .iter()
                    .rfind(|(start, _, _)| *start <= a.min(h))
                    .map_or(0, |(_, before, len)| before + if down { *len } else { 0 });
                (a + shift, h + shift)
            })
            .collect();
        self.apply(&edits, false);
        self.place_clamped(cursors);
    }

    fn place_clamped(&mut self, cursors: Vec<(usize, usize)>) {
        let len = self.text().len_chars();
        self.place(
            cursors
                .into_iter()
                .map(|(a, h)| (a.min(len), h.min(len)))
                .collect(),
        );
    }

    /// Cmd-Shift-K: removes the touched lines; each caret keeps its column on the next line.
    pub fn delete_lines(&mut self) {
        let rope = self.text().clone();
        let blocks = self.line_blocks(true);
        let targets: Vec<(usize, usize)> = self
            .cursors()
            .iter()
            .map(|&(_, h)| {
                let line = rope.char_to_line(h);
                let kept = blocks
                    .iter()
                    .find(|b| b.contains(&line))
                    .map_or(line, |b| b.start);
                let gone: usize = blocks
                    .iter()
                    .filter(|b| b.end <= kept)
                    .map(Range::len)
                    .sum();
                (kept - gone, h - rope.line_to_char(line))
            })
            .collect();
        let edits: Vec<_> = blocks
            .iter()
            .map(|block| {
                let range = if block.end < rope.len_lines() {
                    rope.line_to_char(block.start)..rope.line_to_char(block.end)
                } else if block.start == 0 {
                    0..rope.len_chars()
                } else {
                    // The last line has no break of its own, so take the one before it.
                    self.line_bounds(block.start - 1).1..rope.len_chars()
                };
                (range, String::new())
            })
            .collect();
        self.apply(&edits, false);
        let cursors = targets
            .into_iter()
            .map(|(line, column)| {
                let (start, end) = self.line_bounds(line);
                let at = (start + column).min(end);
                (at, at)
            })
            .collect();
        self.place(cursors);
    }

    /// Text for a copy with no selection: each caret's whole line.
    #[must_use]
    pub fn copied_lines(&self) -> String {
        self.line_blocks(true)
            .into_iter()
            .flatten()
            .map(|l| self.line_content(l) + "\n")
            .collect()
    }

    /// Pastes a whole-line copy above each caret's line.
    pub fn paste_lines(&mut self, text: &str) {
        let text = text.replace("\r\n", "\n").replace('\n', self.newline);
        let mut starts: Vec<usize> = self
            .state
            .selections
            .iter()
            .map(|r| self.line_bounds_at(r.start).0)
            .collect();
        starts.dedup();
        let edits: Vec<_> = starts.into_iter().map(|s| (s..s, text.clone())).collect();
        self.apply(&edits, false);
    }

    /// Where word delete stops: a run of blanks goes alone, as in Monaco.
    #[must_use]
    pub fn word_delete_target(&self, pos: usize, right: bool) -> usize {
        let rope = self.text();
        let blank = |i: usize| matches!(rope.char(i), ' ' | '\t');
        let mut at = pos;
        if right {
            while at < rope.len_chars() && blank(at) {
                at += 1;
            }
        } else {
            while at > 0 && blank(at - 1) {
                at -= 1;
            }
        }
        if at.abs_diff(pos) > 1 {
            at
        } else {
            self.step_word(pos, right)
        }
    }
}

#[cfg(test)]
mod tests;
