use super::*;
impl Review {
    pub(super) fn note(&self, i: usize, n: usize) -> Option<usize> {
        self.notes.get(&(i, n)).copied()
    }
    /// The pointer was released on a "+" control; a drag from another line selects a range.
    pub(super) fn finish_note(
        &mut self,
        i: usize,
        n: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some((file, start)) = self.drag_note.take()
            && file == i
        {
            let end = start.max(n);
            let initial = self
                .note(i, end)
                .and_then(|k| self.comments[k]["body"].as_str())
                .unwrap_or_default()
                .to_owned();
            self.open_comment(i, end, initial, Some(window), cx);
            self.draft_start = Some(start.min(n));
            cx.notify()
        }
    }
    pub(super) fn matches_note(&self, doc: &Document, c: &Value) -> bool {
        c["filePath"] == doc.path
            && c["source"] != "markdown"
            && c["side"] != "original"
            && if c["scope"].is_null() {
                !doc.staged || !self.target.paths.iter().any(|(p, s)| !s && p == &doc.path)
            } else {
                c["scope"] == if doc.staged { "staged" } else { "unstaged" }
            }
    }
    pub(super) fn index_notes(&mut self) {
        self.notes.clear();
        for (i, doc) in self.docs.iter().enumerate() {
            for (k, c) in self.comments.iter().enumerate() {
                if self.matches_note(doc, c) {
                    self.notes.entry((i, self.range_for(c).1)).or_insert(k);
                }
            }
        }
    }
    pub(super) fn restore_context(&mut self, i: usize, start: usize) {
        let doc = &self.docs[i];
        let mut rows = self.rows.split_off(start);
        if doc.diff.files().is_empty() && doc.bytes.is_some() {
            rows.push((i, Row::Gap(1..doc.line_count() + 1)));
        }
        for (_, row) in rows {
            match row {
                Row::Gap(gap) => {
                    let mut spans: Vec<_> = self
                        .expanded
                        .get(&i)
                        .into_iter()
                        .flatten()
                        .map(|r| r.start.max(gap.start)..r.end.min(gap.end))
                        .filter(|r| !r.is_empty())
                        .collect();
                    spans.extend(
                        self.notes
                            .range((i, gap.start)..(i, gap.end))
                            .map(|(&(_, n), _)| n..n + 1),
                    );
                    spans.sort_by_key(|r| r.start);
                    let mut next = gap.start;
                    for r in spans {
                        if next < r.start {
                            self.rows.push((i, Row::Gap(next..r.start)))
                        }
                        for n in next.max(r.start)..r.end {
                            self.rows.push((i, doc.context(n)));
                            if self.note(i, n).is_some() {
                                self.rows.push((i, Row::Note(n)))
                            }
                        }
                        next = next.max(r.end);
                    }
                    if next < gap.end {
                        self.rows.push((i, Row::Gap(next..gap.end)))
                    }
                }
                _ => {
                    let note = match &row {
                        Row::Code(_, Some(l)) if self.note(i, l.n).is_some() => Some(l.n),
                        _ => None,
                    };
                    self.rows.push((i, row));
                    if let Some(n) = note {
                        self.rows.push((i, Row::Note(n)))
                    }
                }
            }
        }
    }
    pub(super) fn open_comment(
        &mut self,
        i: usize,
        n: usize,
        initial: String,
        window: Option<&mut Window>,
        cx: &mut Context<Self>,
    ) {
        let field = cx.new(|cx| {
            TextField::new("Comment", cx)
                .with_value(initial)
                .density(orca_ui::primitives::InputDensity::Compact)
        });
        if let Some(w) = window {
            self.draft_return_focus = w.focused(cx);
            self.draft_window = Some(w.window_handle());
            orca_ui::text_field::focus_field(&field, w, cx);
        }
        let weak_win = self.draft_window;
        let sub = cx.subscribe(
            &field,
            move |v, _, event: &TextFieldEvent, cx| match event {
                TextFieldEvent::Submit => v.save_comment(false, cx),
                TextFieldEvent::Cancel => {
                    v.close_comment(weak_win, cx);
                }
                TextFieldEvent::Changed(_) | TextFieldEvent::Focused => {}
            },
        );
        self.draft_start = None;
        self.draft = Some((i, n, field, sub));
        self.pending = None;
    }

    pub(super) fn close_comment(
        &mut self,
        window: Option<AnyWindowHandle>,
        cx: &mut Context<Self>,
    ) {
        self.draft = None;
        let ret = self
            .draft_return_focus
            .take()
            .unwrap_or_else(|| self.focus.clone());
        if let Some(handle) = window {
            let _ = cx.update_window(handle, |_, w, cx| {
                w.focus(&ret, cx);
            });
        }
        cx.notify();
    }

    pub(super) fn save_comment(&mut self, delete: bool, cx: &mut Context<Self>) {
        let Some((i, n, field, _)) = &self.draft else {
            return;
        };
        let (i, n, body) = (*i, *n, field.read(cx).value());
        if self.busy || (!delete && body.trim().is_empty()) {
            return;
        }
        let mut next = self.comments.clone();
        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap_or_default()
            .as_millis() as u64;
        if let Some(k) = self.note(i, n) {
            if delete {
                next.remove(k);
            } else {
                next[k]["body"] = json!(body);
                next[k]["updatedAt"] = json!(now);
                if let Some(m) = next[k].as_object_mut() {
                    m.remove("sentAt");
                }
            }
        } else if !delete {
            let d = &self.docs[i];
            next.push(json!({"id":format!("review-{now}-{i}-{n}"),"worktreeId":self.target.workspace,"filePath":d.path,"source":"diff","scope":if d.staged{"staged"}else{"unstaged"},"side":"modified","lineNumber":n,"body":body,"createdAt":now}));
            if let Some(start) = self.draft_start
                && start < n
                && let Some(note) = next.last_mut()
            {
                note["startLine"] = json!(start)
            }
        }
        let target = self.target.clone();
        let old = self.comments.clone();
        self.busy = true;
        let task = cx.background_spawn(async move { target.comments(Some((old, next))) });
        cx.spawn(async move |this, cx| {
            let result = task.await;
            let _ = this.update(cx, |v, cx| {
                v.busy = false;
                match result {
                    Ok(new) => {
                        v.comments = new;
                        v.rebuild();
                        v.message.clear();
                        let win = v.draft_window.take();
                        v.close_comment(win, cx);
                    }
                    Err(e) => v.message = e,
                }
                if !v.dirty.is_empty() {
                    v.reload(None, cx)
                }
                cx.notify()
            });
        })
        .detach();
    }
}
impl Review {
    pub(super) fn copy_notes(&mut self, _cx: &mut Context<Self>) {
        let text = self
            .comments
            .iter()
            .filter_map(|c| {
                if c["source"] == "markdown" {
                    return None;
                }
                let (a, b) = self.range_for(c);
                let lines = if a == b {
                    a.to_string()
                } else {
                    format!("{a}-{b}")
                };
                Some(format!(
                    "{}:{lines}\n{}",
                    c["filePath"].as_str()?,
                    c["body"].as_str()?
                ))
            })
            .collect::<Vec<_>>()
            .join("\n\n");
        if text.is_empty() {
            return;
        }
        #[cfg(not(feature = "gate"))]
        _cx.write_to_clipboard(ClipboardItem::new_string(text));
        #[cfg(feature = "gate")]
        {
            self.test_copy = text;
        }
    }
}
impl Review {
    pub(super) fn draft_at(&self) -> Option<usize> {
        let (file, line, _, _) = self.draft.as_ref()?;
        self.rows
            .iter()
            .rposition(|(f, r)| f == file && matches!(r,Row::Code(_,Some(l)) if l.n==*line))
            .map(|i| i + 1)
    }
    pub(super) fn composer(&self, pinned: bool, cx: &Context<Self>) -> AnyElement {
        let Some((i, n, field, _)) = &self.draft else {
            return div().into_any_element();
        };
        let t = OrcaTheme::from_app(cx);
        let button = |label: &'static str| {
            div()
                .id(label)
                .relative()
                .cursor_pointer()
                .child(control(label, &t))
                .children(probe(&format!("review-{label}")))
        };
        div()
            .flex()
            .items_center()
            .gap(px(6.))
            .px(px(8.))
            .h(px(36.))
            .w_full()
            .flex_shrink_0()
            .bg(t.muted())
            .when(pinned, |bar| {
                bar.child(
                    div()
                        .truncate()
                        .max_w(relative(0.35))
                        .child(format!("{}:{n}", self.docs[*i].path)),
                )
                .children(probe("review-pinned"))
            })
            .child(div().flex_1().min_w_0().child(field.clone()))
            .child(button("Save").on_click(cx.listener(|v, _, _, cx| v.save_comment(false, cx))))
            .child(button("Cancel").on_click(cx.listener(|v, _, w, cx| {
                v.draft = None;
                v.draft_window = None;
                let ret = v
                    .draft_return_focus
                    .take()
                    .unwrap_or_else(|| v.focus.clone());
                w.focus(&ret, cx);
                cx.notify()
            })))
            .when(self.note(*i, *n).is_some(), |bar| {
                bar.child(
                    button("Delete").on_click(cx.listener(|v, _, _, cx| v.save_comment(true, cx))),
                )
            })
            .into_any_element()
    }
}
