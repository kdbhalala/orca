use super::*;
impl Editor {
    fn insert(&mut self, range: Option<Range<usize>>, s: &str, mark: bool, cx: &mut Context<Self>) {
        let Some(b) = &mut self.buffer else { return };
        if let Some(r) = range.or(self.marked.take()) {
            let rope = b.text();
            if r.end > rope.len_utf16_cu() || r.start > r.end {
                return;
            }
            b.select(
                std::iter::once(rope.utf16_cu_to_char(r.start)..rope.utf16_cu_to_char(r.end))
                    .collect(),
            );
        }
        let start = b.text().char_to_utf16_cu(b.state.selections[0].start);
        b.insert(s, !s.contains('\n'));
        self.anchor = None;
        if mark {
            self.marked = Some(start..b.text().char_to_utf16_cu(b.state.selections[0].end))
        }
        if self.wrap && self.wrapped.item_count() == b.text().len_lines() {
            self.wrapped.scroll_to_reveal_item(rope_line(b));
        }
        self.scroll.scroll_to_item(
            b.text().char_to_line(b.state.selections[0].end),
            ScrollStrategy::Nearest,
        );
        self.changed(cx)
    }
    pub(super) fn key(&mut self, e: &KeyDownEvent, w: &mut Window, cx: &mut Context<Self>) {
        let m = e.keystroke.modifiers;
        let key = e.keystroke.key.as_str();
        let cmd = if cfg!(target_os = "macos") {
            m.platform
        } else {
            m.control
        };
        // Keys bubbling out of a find field must not edit the document.
        if !self.focus.is_focused(w)
            && !matches!((cmd, key), (true, "f" | "s") | (_, "escape" | "tab"))
        {
            return;
        }
        let Some(b) = &mut self.buffer else { return };
        match (cmd, key) {
            (true, "f") => {
                self.find = Some(false);
                self.ensure_find_fields(cx);
                if let Some(f) = &self.find_field {
                    orca_ui::text_field::focus_field(f, w, cx);
                }
            }
            (true, "s") => self.save(false, cx),
            (_, "escape") => {
                self.close_find(Some(w), cx);
                self.closing = false;
            }
            (true, "v") => {
                if let Some(s) = cx.read_from_clipboard().and_then(|i| i.text()) {
                    self.insert(None, &s, false, cx)
                }
            }
            (_, "tab") if self.find.is_some() => {
                let next = !self.find.unwrap_or(false);
                self.find = Some(next);
                let target = if next {
                    &self.replace_field
                } else {
                    &self.find_field
                };
                if let Some(f) = target {
                    orca_ui::text_field::focus_field(f, w, cx);
                }
            }
            (true, "a") => b.select(std::iter::once(0..b.text().len_chars()).collect()),
            (true, "z") => {
                if m.shift {
                    b.redo();
                } else {
                    b.undo();
                }
                self.changed(cx)
            }
            (true, "c" | "x") => {
                let s = b
                    .state
                    .selections
                    .iter()
                    .map(|r| b.text().slice(r.clone()).to_string())
                    .collect::<Vec<_>>()
                    .join("\n");
                cx.write_to_clipboard(ClipboardItem::new_string(s));
                if key == "x" {
                    self.insert(None, "", false, cx)
                }
            }
            (true, "up" | "down" | "home" | "end")
                if (cfg!(target_os = "macos") && matches!(key, "up" | "down"))
                    || (!cfg!(target_os = "macos") && matches!(key, "home" | "end")) =>
            {
                let to_start = matches!(key, "up" | "home");
                let target = if to_start { 0 } else { b.text().len_chars() };
                let range = if m.shift {
                    let anchor = self.anchor.unwrap_or_else(|| {
                        if to_start {
                            b.state.selections[0].end
                        } else {
                            b.state.selections[0].start
                        }
                    });
                    self.anchor = Some(anchor);
                    anchor.min(target)..anchor.max(target)
                } else {
                    self.anchor = None;
                    target..target
                };
                b.select(std::iter::once(range).collect());
                if self.wrap {
                    self.wrapped.scroll_to_reveal_item(rope_line(b));
                }
                self.scroll
                    .scroll_to_item(rope_line(b), ScrollStrategy::Nearest);
            }
            (false, "home" | "end") => {
                let rope = b.text();
                let mut ranges = Vec::new();
                for r in &b.state.selections {
                    let a = self
                        .anchor
                        .filter(|a| m.shift && (*a == r.start || *a == r.end))
                        .unwrap_or(if key == "end" { r.end } else { r.start });
                    let p = if a == r.end { r.start } else { r.end };
                    let line = rope.char_to_line(p);
                    let line_start = rope.line_to_char(line);
                    let next = if key == "home" {
                        line_start
                    } else {
                        line_start
                            + rope
                                .line(line)
                                .to_string()
                                .trim_end_matches(['\r', '\n'])
                                .chars()
                                .count()
                    };
                    if m.shift {
                        ranges.push(a.min(next)..a.max(next));
                        self.anchor = Some(a);
                    } else {
                        ranges.push(next..next);
                    }
                }
                if !m.shift {
                    self.anchor = None;
                }
                b.select(ranges);
                if self.wrap {
                    self.wrapped.scroll_to_reveal_item(rope_line(b));
                }
                self.scroll
                    .scroll_to_item(rope_line(b), ScrollStrategy::Nearest);
            }
            (false, "enter") => self.insert(None, "\n", false, cx),
            (false, "tab") => self.insert(None, "\t", false, cx),
            (false, "left" | "right" | "up" | "down" | "backspace" | "delete") => {
                let delete = matches!(key, "backspace" | "delete");
                let right = matches!(key, "right" | "delete" | "down");
                let rope = b.text();
                let mut ranges = Vec::new();
                for r in &b.state.selections {
                    let a = self
                        .anchor
                        .filter(|a| m.shift && (*a == r.start || *a == r.end))
                        .unwrap_or(if right { r.end } else { r.start });
                    let p = if a == r.end { r.start } else { r.end };
                    let next = if matches!(key, "up" | "down") {
                        let l = rope.char_to_line(p);
                        let col = p - rope.line_to_char(l);
                        let line = if right {
                            (l + 1).min(rope.len_lines() - 1)
                        } else {
                            l.saturating_sub(1)
                        };
                        rope.line_to_char(line)
                            + col.min(
                                rope.line(line)
                                    .to_string()
                                    .trim_end_matches(['\r', '\n'])
                                    .chars()
                                    .count(),
                            )
                    } else if !r.is_empty() && !m.shift {
                        a
                    } else {
                        b.step(p, right)
                    };
                    if delete && !r.is_empty() {
                        ranges.push(r.clone())
                    } else if m.shift || delete {
                        ranges.push(a.min(next)..a.max(next))
                    } else {
                        ranges.push(next..next)
                    }
                    if m.shift {
                        self.anchor = Some(a)
                    }
                }
                if !m.shift {
                    self.anchor = None
                }
                b.select(ranges);
                if self.wrap {
                    self.wrapped.scroll_to_reveal_item(rope_line(b));
                }
                self.scroll
                    .scroll_to_item(rope_line(b), ScrollStrategy::Nearest);
                if delete {
                    b.insert("", false);
                    self.changed(cx)
                }
            }
            _ => return,
        }
        cx.stop_propagation();
        cx.notify()
    }
}
fn rope_line(b: &Buffer) -> usize {
    b.text().char_to_line(b.state.selections[0].end)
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
        let r = &b.state.selections[0];
        Some(UTF16Selection {
            range: b.text().char_to_utf16_cu(r.start)..b.text().char_to_utf16_cu(r.end),
            reversed: false,
        })
    }
    fn marked_text_range(&self, _: &mut Window, _: &mut Context<Self>) -> Option<Range<usize>> {
        self.marked.clone()
    }
    fn unmark_text(&mut self, _: &mut Window, _: &mut Context<Self>) {
        self.marked = None
    }
    fn replace_text_in_range(
        &mut self,
        r: Option<Range<usize>>,
        s: &str,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.insert(r, s, false, cx)
    }
    fn replace_and_mark_text_in_range(
        &mut self,
        r: Option<Range<usize>>,
        s: &str,
        _: Option<Range<usize>>,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.insert(r, s, true, cx)
    }
    fn bounds_for_range(
        &mut self,
        _: Range<usize>,
        b: Bounds<Pixels>,
        _: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<Bounds<Pixels>> {
        Some(b)
    }
    fn character_index_for_point(
        &mut self,
        _: Point<Pixels>,
        _: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<usize> {
        None
    }
}
