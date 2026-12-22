//! Keyboard, mouse, scroll, and IME (`EntityInputHandler`) handling for `TextField`.

use std::ops::Range;
use std::time::Instant;

use gpui::{
    Bounds, ClipboardItem, Context, EntityInputHandler, KeyDownEvent, MouseButton, MouseDownEvent,
    MouseMoveEvent, MouseUpEvent, Pixels, Point, ScrollDelta, ScrollEvent, TextInputConfiguration,
    UTF16Selection, Window, px,
};

use super::{TextField, TextFieldEvent, UNDO_GROUP_PAUSE};

impl TextField {
    pub(super) fn move_caret(&mut self, target: usize, extend: bool, cx: &mut Context<Self>) {
        self.preferred_x = None;
        self.move_caret_keep_col(target, extend, cx);
    }

    fn move_caret_keep_col(&mut self, target: usize, extend: bool, cx: &mut Context<Self>) {
        self.last_edit_at = None;
        let len = self.buffer.text().len_chars();
        let target = target.min(len);
        if extend {
            let anchor = self.anchor.unwrap_or_else(|| {
                let r = &self.buffer.state.selections[0];
                if target < r.start { r.end } else { r.start }
            });
            self.anchor = Some(anchor);
            self.buffer
                .select_one(anchor.min(target)..anchor.max(target));
        } else {
            self.anchor = None;
            self.buffer.select_one(target..target);
        }
        self.scroll_to_caret = true;
        cx.notify();
    }

    fn visual_line_target(&self, end: bool) -> Option<usize> {
        if !self.multiline {
            return None;
        }
        let layout = self.last_layout.borrow();
        let layout = layout.as_ref()?;
        let byte = self.display_byte_for_char(self.caret_char());
        let (start_b, end_b) = layout.visual_row_bounds_for_byte(byte)?;
        let target_b = if end { end_b } else { start_b };
        Some(self.char_for_display_byte(target_b))
    }

    pub(super) fn drag_to(&mut self, position: Point<Pixels>, cx: &mut Context<Self>) {
        if !self.selecting || self.disabled {
            return;
        }
        let Some(layout) = self.last_layout.borrow().clone() else {
            return;
        };
        let char_idx = self.char_for_display_byte(layout.byte_index_for_point(position));
        let anchor = self.anchor.unwrap_or(self.buffer.state.selections[0].start);
        self.anchor = Some(anchor);
        self.preferred_x = None;
        self.last_edit_at = None;
        self.buffer
            .select_one(anchor.min(char_idx)..anchor.max(char_idx));
        self.scroll_to_caret = true;
        cx.notify();
    }

    fn delete_to(&mut self, target: usize, right: bool, cx: &mut Context<Self>) {
        let sel = self.buffer.state.selections[0].clone();
        if !sel.is_empty() {
            self.buffer.insert("", false);
        } else {
            let caret = sel.end;
            let range = if right {
                caret..target.max(caret)
            } else {
                target.min(caret)..caret
            };
            if range.is_empty() {
                return;
            }
            self.buffer.select_one(range);
            self.buffer.insert("", false);
        }
        self.anchor = None;
        self.scroll_to_caret = true;
        cx.emit(TextFieldEvent::Changed(self.value()));
        cx.notify();
    }

    pub(super) fn handle_key_down(
        &mut self,
        event: &KeyDownEvent,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.disabled {
            return;
        }
        let m = event.keystroke.modifiers;
        let key = event.keystroke.key.as_str();
        let is_mac = cfg!(target_os = "macos");
        let cmd = if is_mac { m.platform } else { m.control };
        let word_mod = if is_mac { m.alt } else { m.control };
        let line_mod = is_mac && m.platform;

        match key {
            "a" if cmd && !m.alt && !m.shift => {
                self.select_all(cx);
                cx.stop_propagation();
            }
            "c" if cmd && !m.alt && !m.shift => {
                if let Some(selected) = self.selected_text() {
                    cx.write_to_clipboard(ClipboardItem::new_string(selected));
                }
                cx.stop_propagation();
            }
            "x" if cmd && !m.alt && !m.shift => {
                if let Some(cut) = self.cut_selection(cx) {
                    cx.write_to_clipboard(ClipboardItem::new_string(cut));
                }
                cx.stop_propagation();
            }
            "v" if cmd && !m.alt && !m.shift => {
                if let Some(text) = cx.read_from_clipboard().and_then(|item| item.text()) {
                    self.paste_text(&text, cx);
                }
                cx.stop_propagation();
            }
            "z" if cmd && !m.alt => {
                if m.shift {
                    self.redo(cx);
                } else {
                    self.undo(cx);
                }
                cx.stop_propagation();
            }
            "y" if !is_mac && cmd && !m.alt && !m.shift => {
                self.redo(cx);
                cx.stop_propagation();
            }
            "left" | "right" => {
                let right = key == "right";
                let sel = self.buffer.state.selections[0].clone();
                let target = if line_mod {
                    if let Some(v) = self.visual_line_target(right) {
                        v
                    } else {
                        let (start, end) = self.buffer.line_bounds_at(self.caret_char());
                        if right { end } else { start }
                    }
                } else if word_mod {
                    self.buffer.step_word(self.caret_char(), right)
                } else if !sel.is_empty() && !m.shift {
                    if right { sel.end } else { sel.start }
                } else {
                    self.buffer.step(self.caret_char(), right)
                };
                self.move_caret(target, m.shift, cx);
                cx.stop_propagation();
            }
            "home" | "end" => {
                let end = key == "end";
                let doc = !is_mac && m.control;
                let target = if doc {
                    if end {
                        self.buffer.text().len_chars()
                    } else {
                        0
                    }
                } else if let Some(v) = self.visual_line_target(end) {
                    v
                } else {
                    let (start, line_end) = self.buffer.line_bounds_at(self.caret_char());
                    if end { line_end } else { start }
                };
                self.move_caret(target, m.shift, cx);
                cx.stop_propagation();
            }
            "up" | "down" => {
                let down = key == "down";
                if is_mac && m.platform {
                    let target = if down {
                        self.buffer.text().len_chars()
                    } else {
                        0
                    };
                    self.move_caret(target, m.shift, cx);
                    cx.stop_propagation();
                } else if self.multiline {
                    let visual = {
                        let layout = self.last_layout.borrow();
                        layout.as_ref().and_then(|l| {
                            let b = self.display_byte_for_char(self.caret_char());
                            l.visual_move_vertical(b, down, self.preferred_x)
                                .map(|(nb, x)| (self.char_for_display_byte(nb), x))
                        })
                    };
                    if let Some((target, x)) = visual {
                        self.preferred_x = Some(x);
                        self.move_caret_keep_col(target, m.shift, cx);
                    } else {
                        let caret = self.caret_char();
                        let rope = self.buffer.text();
                        let line = rope.char_to_line(caret);
                        let col = caret - rope.line_to_char(line);
                        let next_line = if down {
                            (line + 1).min(rope.len_lines().saturating_sub(1))
                        } else {
                            line.saturating_sub(1)
                        };
                        let (start, end) = self.buffer.line_bounds_at(rope.line_to_char(next_line));
                        let target = (start + col).min(end);
                        self.move_caret_keep_col(target, m.shift, cx);
                    }
                    cx.stop_propagation();
                }
            }
            "backspace" | "delete" => {
                let right = key == "delete";
                let target = if line_mod {
                    if let Some(v) = self.visual_line_target(right) {
                        v
                    } else {
                        let (start, end) = self.buffer.line_bounds_at(self.caret_char());
                        if right { end } else { start }
                    }
                } else if word_mod {
                    self.buffer.step_word(self.caret_char(), right)
                } else {
                    self.buffer.step(self.caret_char(), right)
                };
                self.delete_to(target, right, cx);
                cx.stop_propagation();
            }
            "enter" => {
                if self.multiline {
                    if cmd {
                        cx.emit(TextFieldEvent::Submit);
                    } else {
                        self.insert_text("\n", false, cx);
                    }
                    cx.stop_propagation();
                } else {
                    cx.emit(TextFieldEvent::Submit);
                }
            }
            "escape" => {
                if self.marked.take().is_some() {
                    self.preedit_before = None;
                    cx.notify();
                    cx.stop_propagation();
                } else {
                    cx.emit(TextFieldEvent::Cancel);
                }
            }
            _ => {}
        }
    }

    fn apply_input_replacement(
        &mut self,
        range_utf16: Option<Range<usize>>,
        text: &str,
        mark: bool,
        new_selected_range: Option<Range<usize>>,
        cx: &mut Context<Self>,
    ) {
        if self.disabled {
            return;
        }
        let cleaned = self.clean(text);
        let rope = self.buffer.text();
        let target_utf16 = range_utf16
            .or_else(|| self.marked.clone())
            .unwrap_or_else(|| {
                let r = &self.buffer.state.selections[0];
                rope.char_to_utf16_cu(r.start)..rope.char_to_utf16_cu(r.end)
            });
        let len_utf16 = rope.len_utf16_cu();
        let start_u16 = target_utf16.start.min(len_utf16);
        let end_u16 = target_utf16.end.min(len_utf16).max(start_u16);
        let start_char = rope.utf16_cu_to_char(start_u16);
        let end_char = rope.utf16_cu_to_char(end_u16);

        if mark {
            if cleaned.is_empty() {
                if let Some((before, _)) = self.preedit_before.take() {
                    self.buffer.state = before;
                }
                self.marked = None;
                self.anchor = None;
                self.scroll_to_caret = true;
                cx.emit(TextFieldEvent::Changed(self.value()));
                cx.notify();
                return;
            }
            if self.preedit_before.is_none() {
                self.preedit_before = Some((self.buffer.state.clone(), start_u16..end_u16));
            }
            self.buffer.replace_no_undo(start_char..end_char, &cleaned);
            let marked_end_u16 = start_u16 + cleaned.encode_utf16().count();
            self.marked = Some(start_u16..marked_end_u16);
            if let Some(rel) = new_selected_range {
                let r = self.buffer.text();
                let rel_start = (start_u16 + rel.start).min(marked_end_u16);
                let rel_end = (start_u16 + rel.end).min(marked_end_u16).max(rel_start);
                let sc = r.utf16_cu_to_char(rel_start);
                let ec = r.utf16_cu_to_char(rel_end);
                self.buffer.select_one(sc..ec);
                self.anchor = (sc != ec).then_some(sc);
            } else {
                let r = self.buffer.text();
                let ec = r.utf16_cu_to_char(marked_end_u16);
                self.buffer.select_one(ec..ec);
                self.anchor = None;
            }
        } else {
            let now = Instant::now();
            let breaks_group = cleaned.chars().any(char::is_whitespace);
            let pause_expired = self
                .last_edit_at
                .is_some_and(|t| now.saturating_duration_since(t) > UNDO_GROUP_PAUSE);
            let group = !breaks_group && !pause_expired && cleaned.chars().count() == 1;
            if let Some((before, orig_range)) = self.preedit_before.take() {
                self.buffer.state = before;
                let r = self.buffer.text();
                let len = r.len_utf16_cu();
                let s = orig_range.start.min(len);
                let e = orig_range.end.min(len).max(s);
                let sc = r.utf16_cu_to_char(s);
                let ec = r.utf16_cu_to_char(e);
                self.buffer.select_one(sc..ec);
                self.buffer.insert(&cleaned, false);
                self.buffer.break_undo_group();
            } else {
                if !group {
                    self.buffer.break_undo_group();
                }
                if (start_char..end_char) != self.buffer.state.selections[0] {
                    self.buffer.select_one(start_char..end_char);
                }
                self.buffer.insert(&cleaned, group);
            }
            self.last_edit_at = (!breaks_group).then_some(now);
            self.preferred_x = None;
            self.marked = None;
            self.anchor = None;
        }
        self.scroll_to_caret = true;
        cx.emit(TextFieldEvent::Changed(self.value()));
        cx.notify();
    }

    pub(super) fn handle_mouse_down(
        &mut self,
        event: &MouseDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.disabled {
            return;
        }
        self.focus_handle.focus(window, cx);
        cx.emit(TextFieldEvent::Focused);
        let Some(layout) = self.last_layout.borrow().clone() else {
            cx.notify();
            return;
        };
        let char_idx = self.char_for_display_byte(layout.byte_index_for_point(event.position));
        match event.click_count {
            2 => {
                let range = self.buffer.word_range_at(char_idx);
                self.anchor = Some(range.start);
                self.buffer.select_one(range);
                self.selecting = false;
            }
            3 => {
                let (start, end) = if self.multiline {
                    self.buffer.line_bounds_at(char_idx)
                } else {
                    (0, self.buffer.text().len_chars())
                };
                self.anchor = Some(start);
                self.buffer.select_one(start..end);
                self.selecting = false;
            }
            _ => {
                self.selecting = true;
                self.move_caret(char_idx, event.modifiers.shift, cx);
            }
        }
        self.scroll_to_caret = true;
        cx.stop_propagation();
        cx.notify();
    }

    pub(super) fn handle_mouse_move(
        &mut self,
        event: &MouseMoveEvent,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !self.selecting || event.pressed_button != Some(MouseButton::Left) || self.disabled {
            return;
        }
        self.drag_to(event.position, cx);
        cx.stop_propagation();
    }

    pub(super) fn handle_mouse_up(
        &mut self,
        _: &MouseUpEvent,
        _: &mut Window,
        _: &mut Context<Self>,
    ) {
        self.selecting = false;
    }

    pub(super) fn handle_scroll(
        &mut self,
        event: &ScrollEvent,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !self.multiline {
            return;
        }
        let Some(layout) = self.last_layout.borrow().clone() else {
            return;
        };
        let max_y = (layout.content_height - layout.viewport.size.height).max(px(0.0));
        if max_y <= px(0.0) {
            return;
        }
        let dy = match event.delta {
            ScrollDelta::Pixels(p) => -p.y,
            ScrollDelta::Lines(l) => -l.y * layout.line_height,
        };
        let next = (self.scroll_y + dy).clamp(px(0.0), max_y);
        if next != self.scroll_y {
            self.scroll_y = next;
            cx.stop_propagation();
            cx.notify();
        }
    }
}

impl EntityInputHandler for TextField {
    fn text_for_range(
        &mut self,
        range: Range<usize>,
        adjusted_range: &mut Option<Range<usize>>,
        _: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<String> {
        if self.password || self.disabled {
            return None;
        }
        let rope = self.buffer.text();
        let len = rope.len_utf16_cu();
        let start = rope.try_utf16_cu_to_char(range.start.min(len)).ok()?;
        let end = rope
            .try_utf16_cu_to_char(range.end.min(len).max(range.start.min(len)))
            .ok()?;
        *adjusted_range = Some(rope.char_to_utf16_cu(start)..rope.char_to_utf16_cu(end));
        Some(rope.get_slice(start..end)?.to_string())
    }

    fn selected_text_range(
        &mut self,
        _: bool,
        _: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<UTF16Selection> {
        if self.disabled {
            return None;
        }
        let rope = self.buffer.text();
        let r = &self.buffer.state.selections[0];
        let reversed = self.anchor.is_some_and(|a| a == r.end && r.start != r.end);
        Some(UTF16Selection {
            range: rope.char_to_utf16_cu(r.start)..rope.char_to_utf16_cu(r.end),
            reversed,
        })
    }

    fn marked_text_range(&self, _: &mut Window, _: &mut Context<Self>) -> Option<Range<usize>> {
        self.marked.clone()
    }

    fn unmark_text(&mut self, _: &mut Window, cx: &mut Context<Self>) {
        if self.marked.take().is_some() {
            if let Some((before, orig_range)) = self.preedit_before.take() {
                let committed = self.buffer.text().to_string();
                let sel = self.buffer.state.selections.clone();
                let marked_text = {
                    let r = self.buffer.text();
                    let s = r.utf16_cu_to_char(orig_range.start.min(r.len_utf16_cu()));
                    let e = sel[0].end.max(s).min(r.len_chars());
                    r.slice(s..e).to_string()
                };
                self.buffer.state = before;
                let r = self.buffer.text();
                let len = r.len_utf16_cu();
                let s = r.utf16_cu_to_char(orig_range.start.min(len));
                let e = r.utf16_cu_to_char(orig_range.end.min(len).max(orig_range.start.min(len)));
                self.buffer.select_one(s..e);
                self.buffer.insert(&marked_text, false);
                self.buffer.state.text = ropey::Rope::from_str(&committed);
                self.buffer.state.selections = sel;
            }
            cx.notify();
        }
    }

    fn paste(&mut self, item: ClipboardItem, _: &mut Window, cx: &mut Context<Self>) {
        if let Some(text) = item.text() {
            self.paste_text(&text, cx);
        }
    }

    fn replace_text_in_range(
        &mut self,
        range_utf16: Option<Range<usize>>,
        text: &str,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.apply_input_replacement(range_utf16, text, false, None, cx);
    }

    fn replace_and_mark_text_in_range(
        &mut self,
        range_utf16: Option<Range<usize>>,
        new_text: &str,
        new_selected_range: Option<Range<usize>>,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.apply_input_replacement(range_utf16, new_text, true, new_selected_range, cx);
    }

    fn bounds_for_range(
        &mut self,
        range_utf16: Range<usize>,
        element_bounds: Bounds<Pixels>,
        _: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<Bounds<Pixels>> {
        let layout = self.last_layout.borrow();
        let Some(layout) = layout.as_ref() else {
            return Some(element_bounds);
        };
        let rope = self.buffer.text();
        let len = rope.len_utf16_cu();
        let start_char = rope.utf16_cu_to_char(range_utf16.start.min(len));
        let end_char =
            rope.utf16_cu_to_char(range_utf16.end.min(len).max(range_utf16.start.min(len)));
        let start_byte = self.display_byte_for_char(start_char);
        let end_byte = self.display_byte_for_char(end_char);
        Some(layout.bounds_for_bytes(start_byte..end_byte))
    }

    fn character_index_for_point(
        &mut self,
        point: Point<Pixels>,
        _: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<usize> {
        let layout = self.last_layout.borrow();
        let layout = layout.as_ref()?;
        let char_idx = self.char_for_display_byte(layout.byte_index_for_point(point));
        Some(self.buffer.text().char_to_utf16_cu(char_idx))
    }

    fn accepts_text_input(&self, _: &mut Window, _: &mut Context<Self>) -> bool {
        !self.disabled
    }

    fn text_input_configuration(
        &mut self,
        _: &mut Window,
        _: &mut Context<Self>,
    ) -> TextInputConfiguration {
        if self.password {
            TextInputConfiguration {
                autocorrect: false,
                suggestions: false,
                ..TextInputConfiguration::default()
            }
        } else {
            TextInputConfiguration::default()
        }
    }
}
