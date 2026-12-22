//! Keys (Monaco's defaults) and the platform text input.

use super::*;
use crate::language;
use orca_ui::buffer::Indent;

/// Marks a clipboard entry made from whole lines.
const LINES: &str = "orca-line";

#[derive(Clone, Copy)]
enum Motion {
    Char(bool),
    Word(bool),
    /// Start or end of the visual row.
    Row(bool),
    /// Down by this many visual rows (negative: up).
    Rows(isize),
    Document(bool),
}

fn comment_tokens(ext: &str) -> Option<(&'static str, &'static str)> {
    Some(match ext {
        "rs" | "zig" | "ts" | "tsx" | "js" | "jsx" | "mjs" | "cjs" | "json" | "jsonc" | "c"
        | "h" | "cc" | "cpp" | "hpp" | "java" | "go" | "swift" | "kt" | "scss" | "less"
        | "dart" | "proto" | "php" => ("//", ""),
        "py" | "make" | "dockerfile" | "sh" | "bash" | "zsh" | "toml" | "yaml" | "yml" | "rb" => {
            ("#", "")
        }
        "sql" | "lua" => ("--", ""),
        "css" => ("/*", "*/"),
        "html" | "htm" | "md" | "xml" | "svg" | "vue" => ("<!--", "-->"),
        _ => return None,
    })
}

impl Editor {
    /// After any change to the text.
    pub(super) fn edited(&mut self, cx: &mut Context<Self>) {
        self.goal.clear();
        self.reveal_caret();
        self.changed(cx);
    }

    pub(super) fn reveal_caret(&mut self) {
        if let Some(b) = &self.buffer {
            self.reveal = Some((b.cursors()[0].1, false));
        }
    }

    pub(super) fn indent(&self) -> Indent {
        self.indent.unwrap_or(Indent {
            tabs: false,
            width: 2,
        })
    }

    /// Where `motion` takes a caret at `pos`; `goal` is the column vertical moves aim for.
    fn target(
        &self,
        pos: usize,
        motion: Motion,
        goal: &mut Option<Pixels>,
        w: &mut Window,
        cx: &App,
    ) -> usize {
        let Some(b) = &self.buffer else { return pos };
        let rope = b.text();
        match motion {
            Motion::Char(right) => b.step(pos, right),
            Motion::Word(right) => b.step_word(pos, right),
            Motion::Document(end) => {
                if end {
                    rope.len_chars()
                } else {
                    0
                }
            }
            Motion::Row(end) => {
                let line = rope.char_to_line(pos);
                if end && !self.wrap {
                    return b.line_bounds(line).1;
                }
                let Some((layout, base)) = self.shape(line, |n, _| n == 1, w, cx) else {
                    return pos;
                };
                let byte = rope.char_to_byte(pos) - base;
                let Some((start, stop)) = layout.visual_row_bounds_for_byte(byte) else {
                    return pos;
                };
                if end {
                    return rope.byte_to_char(base + stop);
                }
                let row_start = rope.byte_to_char(base + start);
                if start > 0 {
                    return row_start;
                }
                // Home toggles between the first non-blank and column 0.
                let blanks = rope
                    .line(line)
                    .chars()
                    .take_while(|c| *c == ' ' || *c == '\t')
                    .count();
                if pos == row_start + blanks {
                    row_start
                } else {
                    row_start + blanks
                }
            }
            Motion::Rows(n) => {
                let line = rope.char_to_line(pos);
                let span = n.unsigned_abs();
                let first = line.saturating_sub(span);
                let count = line - first + span + 1;
                let Some((layout, base)) = self.shape(first, |l, _| l == count, w, cx) else {
                    return pos;
                };
                let mut byte = rope.char_to_byte(pos) - base;
                for _ in 0..span {
                    let Some((next, x)) = layout.visual_move_vertical(byte, n > 0, *goal) else {
                        break;
                    };
                    byte = next;
                    *goal = Some(x);
                }
                rope.byte_to_char((base + byte).min(rope.len_bytes()))
            }
        }
    }

    fn move_carets(&mut self, motion: Motion, extend: bool, w: &mut Window, cx: &App) {
        let Some(b) = &self.buffer else { return };
        let cursors = b.cursors();
        let vertical = matches!(motion, Motion::Rows(_));
        let mut goals = std::mem::take(&mut self.goal);
        goals.resize(cursors.len(), None);
        if !vertical {
            goals.fill(None);
        }
        let moved: Vec<(usize, usize)> = cursors
            .iter()
            .zip(&mut goals)
            .map(|(&(anchor, head), goal)| {
                let (low, high) = (anchor.min(head), anchor.max(head));
                // Without Shift, a selection collapses toward the direction of travel.
                let to = match motion {
                    Motion::Char(right) if !extend && low != high => {
                        if right {
                            high
                        } else {
                            low
                        }
                    }
                    Motion::Rows(n) if !extend && low != high => {
                        self.target(if n > 0 { high } else { low }, motion, goal, w, cx)
                    }
                    _ => self.target(head, motion, goal, w, cx),
                };
                (if extend { anchor } else { to }, to)
            })
            .collect();
        if let Some(b) = &mut self.buffer {
            let columns: std::collections::HashMap<_, _> =
                moved.iter().map(|&(_, h)| h).zip(goals).collect();
            b.select_cursors(moved);
            goals = b
                .cursors()
                .iter()
                .map(|(_, h)| columns.get(h).copied().flatten())
                .collect();
        }
        self.goal = goals;
        self.reveal_caret();
    }

    /// Deletes each selection, or from each caret to where `motion` goes.
    fn delete(&mut self, motion: Motion, w: &mut Window, cx: &mut Context<Self>) {
        let Some(b) = &self.buffer else { return };
        let ranges: Vec<Range<usize>> = b
            .state
            .selections
            .iter()
            .map(|r| {
                if !r.is_empty() {
                    return r.clone();
                }
                let caret = r.end;
                if matches!(motion, Motion::Char(false)) {
                    let start = b.text().line_to_char(b.text().char_to_line(caret));
                    if caret > start
                        && b.text().char(caret - 1) == ' '
                        && b.text().slice(start..caret).chars().all(|c| c == ' ')
                    {
                        return caret - 1 - (caret - start - 1) % self.indent().width..caret;
                    }
                }
                let mut to = match motion {
                    Motion::Word(right) => b.word_delete_target(caret, right),
                    _ => self.target(caret, motion, &mut None, w, cx),
                };
                // At the row edge already: take the line break.
                if let Motion::Row(end) = motion
                    && (to == caret || (!end && to > caret))
                {
                    to = b.step(caret, end);
                }
                caret.min(to)..caret.max(to)
            })
            .collect();
        let Some(b) = &mut self.buffer else { return };
        b.delete_ranges(
            ranges,
            if let Motion::Char(right) = motion {
                Some(right)
            } else {
                None
            },
        );
        self.edited(cx);
    }

    fn copy(&mut self, cut: bool, cx: &mut Context<Self>) {
        let Some(b) = &mut self.buffer else { return };
        let lines = b.state.selections.iter().all(Range::is_empty);
        let item = if lines {
            ClipboardItem::new_string_with_metadata(b.copied_lines(), LINES.into())
        } else {
            let text: Vec<String> = b
                .state
                .selections
                .iter()
                .filter(|r| !r.is_empty())
                .map(|r| b.text().slice(r.clone()).to_string())
                .collect();
            ClipboardItem::new_string(text.join("\n"))
        };
        cx.write_to_clipboard(item);
        if cut {
            if lines {
                b.delete_lines();
            } else {
                b.insert("", false);
            }
            self.edited(cx);
        }
    }

    fn paste(&mut self, cx: &mut Context<Self>) {
        let Some(item) = cx.read_from_clipboard() else {
            return;
        };
        let (Some(text), Some(b)) = (item.text(), &mut self.buffer) else {
            return;
        };
        if item.metadata().is_some_and(|m| m == LINES) {
            b.paste_lines(&text);
        } else {
            // One line per caret when the counts match, as Monaco spreads them.
            let parts: Vec<&str> = text.lines().collect();
            let carets = b.state.selections.len();
            if carets > 1 && parts.len() == carets {
                b.insert_each(&parts, false);
            } else {
                b.insert(&text, false);
            }
        }
        self.edited(cx);
    }

    /// Runs a buffer edit and follows the caret.
    fn edit(&mut self, cx: &mut Context<Self>, run: impl FnOnce(&mut Buffer)) {
        if let Some(b) = &mut self.buffer {
            run(b);
            self.marked = None;
            self.edited(cx);
        }
    }

    pub(super) fn key(&mut self, e: &KeyDownEvent, w: &mut Window, cx: &mut Context<Self>) {
        let m = e.keystroke.modifiers;
        let key = e.keystroke.key.as_str();
        let cmd = if cfg!(target_os = "macos") {
            m.platform
        } else {
            m.control
        };
        if cmd && m.shift && key == "v" && (self.preview.is_some() || self.ext == "svg") {
            self.set_rendered(!self.rendered, w, cx);
            cx.stop_propagation();
            return;
        }
        if self.rendered && !matches!((cmd, key), (true, "s")) {
            return;
        }
        // Keys bubbling out of a bar field must not edit the document.
        if !self.focus.is_focused(w)
            && !matches!((cmd, key), (true, "f" | "s") | (_, "escape" | "tab"))
        {
            return;
        }
        if self.buffer.is_none() {
            return;
        }
        if !self.command(cmd, key, m, w, cx) && !self.motion(cmd, key, m, w, cx) {
            return;
        }
        cx.stop_propagation();
        cx.notify()
    }

    fn command(
        &mut self,
        cmd: bool,
        key: &str,
        m: Modifiers,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let indent = self.indent();
        match (cmd, key) {
            (true, "up" | "down") if m.alt => {
                if let Some(b) = &self.buffer {
                    let mut all = b.cursors();
                    let n = if key == "up" { -1 } else { 1 };
                    let added: Vec<_> = all
                        .iter()
                        .map(|&(_, h)| {
                            let p = self.target(h, Motion::Rows(n), &mut None, w, cx);
                            (p, p)
                        })
                        .collect();
                    all.extend(added);
                    if let Some(b) = &mut self.buffer {
                        b.select_cursors(all);
                    }
                    self.goal.clear();
                    self.reveal_caret();
                }
            }
            (true, "f") => self.open_find(false, w, cx),
            (true, "s") => self.save(false, cx),
            (_, "escape") => {
                if self.find.is_some() || self.goto_field.is_some() {
                    self.close_find(Some(w), cx);
                } else if let Some(b) = &mut self.buffer {
                    let (anchor, head) = b.cursors()[0];
                    let keep = if b.state.selections.len() > 1 {
                        (anchor, head)
                    } else {
                        (head, head)
                    };
                    b.select_cursors(vec![keep]);
                }
                self.closing = false;
            }
            (_, "tab") if self.find.is_some() && !self.focus.is_focused(w) => {
                self.open_find(!self.find.unwrap_or(false), w, cx);
            }
            (_, "tab") if self.goto_field.is_some() => {}
            (false, "tab") if m.shift => self.edit(cx, |b| b.outdent_lines(indent)),
            (false, "tab") => self.edit(cx, |b| b.tab(indent)),
            (false, "enter") => {
                let python = self
                    .buffer
                    .as_ref()
                    .is_some_and(|b| language::detect(&self.ext, b.text()) == "py");
                self.edit(cx, |b| b.newline_code(indent, python))
            }
            (true, "v") => self.paste(cx),
            (true, "c") => self.copy(false, cx),
            (true, "x") => self.copy(true, cx),
            (true, "a") => {
                if let Some(b) = &mut self.buffer {
                    b.select(std::iter::once(0..b.text().len_chars()).collect());
                }
            }
            (true, "z") if m.shift => self.edit(cx, |b| {
                b.redo();
            }),
            (true, "z") => self.edit(cx, |b| {
                b.undo();
            }),
            (true, "y") if !cfg!(target_os = "macos") => self.edit(cx, |b| {
                b.redo();
            }),
            (true, "d") if !m.shift && !m.alt => self.add_next_occurrence(cx),
            (true, "k") if m.shift => self.edit(cx, Buffer::delete_lines),
            (true, "/") => {
                if let Some((open, close)) = self
                    .buffer
                    .as_ref()
                    .and_then(|b| comment_tokens(language::detect(&self.ext, b.text())))
                {
                    self.edit(cx, |b| b.toggle_comment(open, close));
                }
            }
            (_, "g") if m.control && !m.shift && !m.alt => self.open_go_to_line(w, cx),
            (false, "up" | "down") if m.alt && !m.control => {
                let down = key == "down";
                if m.shift {
                    self.edit(cx, |b| b.copy_lines(down));
                } else {
                    self.edit(cx, |b| b.move_lines(down));
                }
            }
            _ => return false,
        }
        true
    }

    fn motion(
        &mut self,
        cmd: bool,
        key: &str,
        m: Modifiers,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let mac = cfg!(target_os = "macos");
        let word = if mac { m.alt } else { m.control };
        let line = mac && m.platform;
        let forward = matches!(key, "right" | "down" | "end" | "pagedown" | "delete");
        // The last row drawn stays on screen after a page move.
        let page = (self.view.area.size.height / self.view.line_height) as isize - 1;
        let motion = match key {
            "left" | "right" if line => Motion::Row(forward),
            "left" | "right" if word => Motion::Word(forward),
            "left" | "right" => Motion::Char(forward),
            "up" | "down" if line => Motion::Document(forward),
            "up" | "down" => Motion::Rows(if forward { 1 } else { -1 }),
            "pageup" | "pagedown" => {
                let rows = if forward { page } else { -page }.clamp(-500, 500);
                self.view.top_px += self.view.line_height * rows as f32;
                Motion::Rows(rows)
            }
            "home" | "end" if cmd && !mac => Motion::Document(forward),
            "home" | "end" => Motion::Row(forward),
            "backspace" | "delete" => {
                let by = if line {
                    Motion::Row(forward)
                } else if word {
                    Motion::Word(forward)
                } else {
                    Motion::Char(forward)
                };
                self.delete(by, w, cx);
                return true;
            }
            _ => return false,
        };
        self.move_carets(motion, m.shift, w, cx);
        true
    }
}

impl EntityInputHandler for Editor {
    fn text_for_range(
        &mut self,
        r: Range<usize>,
        adjust: &mut Option<Range<usize>>,
        _: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<String> {
        let t = self.buffer.as_ref()?.text();
        let a = t.try_utf16_cu_to_char(r.start).ok()?;
        let z = t.try_utf16_cu_to_char(r.end).ok()?;
        *adjust = Some(t.char_to_utf16_cu(a)..t.char_to_utf16_cu(z));
        Some(t.get_slice(a..z)?.to_string())
    }

    fn selected_text_range(
        &mut self,
        _: bool,
        _: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<UTF16Selection> {
        let b = self.buffer.as_ref()?;
        let (anchor, head) = b.cursors()[0];
        let at = |c| b.text().char_to_utf16_cu(c);
        Some(UTF16Selection {
            range: at(anchor.min(head))..at(anchor.max(head)),
            reversed: head < anchor,
        })
    }

    fn marked_text_range(&self, _: &mut Window, _: &mut Context<Self>) -> Option<Range<usize>> {
        self.marked.clone()
    }

    fn unmark_text(&mut self, _: &mut Window, cx: &mut Context<Self>) {
        if let Some(b) = &mut self.buffer {
            b.end_compose();
        }
        self.marked = None;
        cx.notify();
    }

    fn replace_text_in_range(
        &mut self,
        r: Option<Range<usize>>,
        s: &str,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(b) = &mut self.buffer else { return };
        if b.composing() {
            b.commit_compose(s);
        } else {
            if !select_utf16(b, r) {
                return;
            }
            language::type_text(b, &self.ext, self.syntax.as_ref(), s);
        }
        self.marked = None;
        self.edited(cx);
    }

    fn replace_and_mark_text_in_range(
        &mut self,
        r: Option<Range<usize>>,
        s: &str,
        selected: Option<Range<usize>>,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(b) = &mut self.buffer else { return };
        if s.is_empty() {
            b.cancel_compose();
            self.marked = None;
            return self.edited(cx);
        }
        if !b.composing() && !select_utf16(b, r) {
            return;
        }
        b.compose(s);
        let rope = b.text();
        let end = rope.char_to_utf16_cu(b.state.selections[0].end);
        let start = end.saturating_sub(s.encode_utf16().count());
        self.marked = Some(start..end);
        // The IME may keep its caret inside the preedit text.
        if let Some(sel) = selected
            && b.state.selections.len() == 1
        {
            let at = |n: usize| rope.utf16_cu_to_char((start + n).min(end));
            let inner = (at(sel.start), at(sel.end));
            b.select_cursors(vec![inner]);
        }
        self.edited(cx);
    }

    fn bounds_for_range(
        &mut self,
        r: Range<usize>,
        element: Bounds<Pixels>,
        _: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<Bounds<Pixels>> {
        let (Some((layout, base)), Some(b)) = (&self.view.layout, &self.buffer) else {
            return Some(element);
        };
        let rope = b.text();
        let byte = |n: usize| {
            let at = rope.char_to_byte(rope.utf16_cu_to_char(n.min(rope.len_utf16_cu())));
            at.checked_sub(*base)
        };
        match (byte(r.start), byte(r.end)) {
            (Some(start), Some(end)) => Some(layout.bounds_for_bytes(start..end.max(start))),
            _ => Some(element),
        }
    }

    fn character_index_for_point(
        &mut self,
        point: Point<Pixels>,
        _: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<usize> {
        let at = self.char_at(point)?;
        Some(self.buffer.as_ref()?.text().char_to_utf16_cu(at))
    }
}

/// Selects an IME-given range unless it already is the primary selection, which keeps
/// the other carets. `false` when the range is not in the document.
fn select_utf16(b: &mut Buffer, r: Option<Range<usize>>) -> bool {
    let Some(r) = r else { return true };
    let rope = b.text();
    if r.end > rope.len_utf16_cu() || r.start > r.end {
        return false;
    }
    let range = rope.utf16_cu_to_char(r.start)..rope.utf16_cu_to_char(r.end);
    if range != b.state.selections[0] {
        b.select(std::iter::once(range).collect());
    }
    true
}
