mod backend;
mod watch;
use futures::StreamExt;
use gpui::prelude::FluentBuilder;
mod rows;
use crate::tab_bar::TabGroupTreeView;
use backend::Target;
use gpui::*;
use orca_git::source_control::diff;
use orca_ui::{OrcaTheme, TextField, TextFieldEvent};
use rows::{Document, Line, Row};
use serde_json::{Value, json};
use std::sync::Arc;

pub struct Review {
    target: Target,
    panel: Option<WeakEntity<crate::right_sidebar::RightSidebarView>>,
    docs: Vec<Arc<Document>>,
    rows: Vec<(usize, Row)>,
    collapsed: std::collections::HashSet<usize>,
    layout_loaded: bool,
    side: bool,
    pending: Option<(usize, usize)>,
    message: String,
    watchers: Vec<Task<()>>,
    dirty: bool,
    busy: bool,
    comments: Vec<Value>,
    draft: Option<(usize, usize, Entity<TextField>, Subscription)>,
    draft_return_focus: Option<FocusHandle>,
    draft_window: Option<AnyWindowHandle>,
    focus: FocusHandle,
    pub scroll: UniformListScrollHandle,
}
impl TabGroupTreeView {
    pub(crate) fn review(
        &mut self,
        workspace: SharedString,
        root: String,
        host: Option<SharedString>,
        paths: Vec<(String, bool)>,
        panel: WeakEntity<crate::right_sidebar::RightSidebarView>,
        cx: &mut Context<Self>,
    ) {
        let target = Target {
            workspace: workspace.to_string(),
            root,
            host,
            paths,
        };
        let id = self.layout.add_tab(
            self.layout.focused_group_id,
            workspace,
            "Diff".into(),
            crate::tab_groups::WorkbenchTabKind::Editor,
        );
        let view = cx.new(|cx| {
            let mut v = Review::new(target, cx);
            v.panel = Some(panel);
            v.watch(cx);
            v.reload(None, cx);
            v
        });
        self.attach_tab_view(id, view.into());
        self.sync_terminal_visibility(cx);
        cx.notify()
    }
}
impl Review {
    #[cfg(feature = "gate")]
    pub fn doc_text(&self) -> String {
        let mut out = String::new();
        for (id, row) in &self.rows {
            match row {
                Row::Code(old, new) => {
                    for line in [old.as_ref(), new.as_ref()].into_iter().flatten() {
                        out.push(line.sign);
                        out.push(' ');
                        out.push_str(&line.text);
                        out.push('\n');
                    }
                }
                Row::File => {
                    if let Some(doc) = self.docs.get(*id) {
                        out.push_str(&doc.path);
                        out.push('\n');
                    }
                }
                _ => {}
            }
        }
        out
    }
    fn new(target: Target, cx: &mut Context<Self>) -> Self {
        Self {
            target,
            panel: None,
            docs: Default::default(),
            rows: vec![],
            collapsed: Default::default(),
            layout_loaded: false,
            side: false,
            pending: None,
            message: String::new(),
            watchers: vec![],
            dirty: false,
            busy: false,
            comments: vec![],
            draft: None,
            draft_return_focus: None,
            draft_window: None,
            focus: cx.focus_handle(),
            scroll: UniformListScrollHandle::new(),
        }
    }
    fn rebuild(&mut self) {
        self.rows.clear();
        for (i, d) in self.docs.iter().enumerate() {
            if d.error.is_none() && d.diff.files().is_empty() {
                continue;
            }
            if self.collapsed.contains(&i) {
                self.rows.push((i, Row::File));
                continue;
            }
            d.append(i, self.side, &mut self.rows)
        }
    }
    fn reload(&mut self, action: Option<(usize, usize, bool)>, cx: &mut Context<Self>) {
        if self.busy {
            return;
        }
        self.pending = None;
        self.busy = true;
        self.message = "Loading…".into();
        let target = self.target.clone();
        let change = action.map(|(i, h, discard)| (self.docs[i].clone(), h, discard));
        if self.docs.is_empty() {
            self.docs = target
                .paths
                .iter()
                .map(|(p, s)| {
                    let mut d = Document::new(p.clone(), *s, Default::default(), None);
                    d.error = Some("Loading…".into());
                    Arc::new(d)
                })
                .collect();
            self.rebuild();
        }
        let executor = cx.background_executor().clone();
        let task = cx.background_spawn(async move {
            if let Some((doc, h, discard)) = change {
                target.change(&doc, h, discard)?;
            }
            Ok::<_, String>(target)
        });
        cx.spawn(async move |this, cx| {
            let result = async {
                let target = task.await?;
                let mut loads = futures::stream::iter(0..target.paths.len())
                    .map(|i| {
                        let one = Target {
                            paths: vec![target.paths[i].clone()],
                            root: target.root.clone(),
                            host: target.host.clone(),
                            workspace: target.workspace.clone(),
                        };
                        executor.spawn(async move { (i, one.load_slot()) })
                    })
                    .buffer_unordered(8);
                while let Some((i, doc)) = loads.next().await {
                    this.update(cx, |v, cx| {
                        v.docs[i] = Arc::new(doc);
                        v.rebuild();
                        cx.notify()
                    })
                    .map_err(|e| e.to_string())?;
                }
                drop(loads);
                Ok::<_, String>(executor.spawn(async move { target.comments(None) }).await)
            }
            .await;
            let _ = this.update(cx, |v, cx| {
                v.busy = false;
                match result {
                    Ok(comments) => {
                        if action.is_some()
                            && let Some(panel) = &v.panel
                        {
                            let _ = panel.update(cx, |p, cx| {
                                p.run(crate::right_sidebar::ScAction::Refresh, cx)
                            });
                        }

                        v.rebuild();
                        v.message = if v.rows.is_empty() {
                            "No tracked changes".into()
                        } else {
                            String::new()
                        };
                        match comments {
                            Ok(c) => v.comments = c,
                            Err(e) => v.message = e,
                        }
                    }
                    Err(e) => v.message = e,
                }
                if std::mem::take(&mut v.dirty) {
                    v.reload(None, cx)
                }
                cx.notify()
            });
        })
        .detach();
        cx.notify()
    }
    fn note(&self, i: usize, n: usize) -> Option<usize> {
        let doc = &self.docs[i];
        self.comments.iter().position(|c| {
            c["filePath"] == doc.path
                && c["source"] != "markdown"
                && c["lineNumber"] == n
                && (c["scope"].is_null()
                    || c["scope"] == if doc.staged { "staged" } else { "unstaged" })
        })
    }
    fn open_comment(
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
        self.draft = Some((i, n, field, sub));
        self.pending = None;
    }

    fn close_comment(&mut self, window: Option<AnyWindowHandle>, cx: &mut Context<Self>) {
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

    fn save_comment(&mut self, delete: bool, cx: &mut Context<Self>) {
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
            next.push(json!({"id":format!("review-{now}-{i}-{n}"),"worktreeId":self.target.workspace,"filePath":d.path,"source":"diff","scope":if d.staged{"staged"}else{"unstaged"},"side":"modified","lineNumber":n,"body":body,"createdAt":now}))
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
                        v.message.clear();
                        let win = v.draft_window.take();
                        v.close_comment(win, cx);
                    }
                    Err(e) => v.message = e,
                }
                if std::mem::take(&mut v.dirty) {
                    v.reload(None, cx)
                }
                cx.notify()
            });
        })
        .detach();
    }
    fn row(&self, index: usize, comment: bool, cx: &Context<Self>) -> AnyElement {
        let t = OrcaTheme::from_app(cx);
        let (i, row) = &self.rows[index - usize::from(comment)];
        let i = *i;
        let doc = &self.docs[i];
        let bar = div()
            .id(("row", index))
            .flex()
            .items_center()
            .gap(px(8.))
            .line_height(px(18.))
            .h(px(18.))
            .w_full()
            .overflow_hidden();
        let button = |label: &'static str| {
            let el = div()
                .id(label)
                .relative()
                .cursor_pointer()
                .px(px(6.))
                .rounded(px(t.radii().md))
                .bg(t.muted())
                .child(label);
            #[cfg(feature = "gate")]
            let el = el.child(crate::gate_bounds::probe(format!("review-{label}")));
            el
        };
        match row {
            Row::File => bar
                .bg(t.muted())
                .font_weight(FontWeight::SEMIBOLD)
                .cursor_pointer()
                .on_click(cx.listener(move |v, _, _, cx| {
                    if !v.collapsed.remove(&i) {
                        v.collapsed.insert(i);
                    }
                    v.rebuild();
                    cx.notify()
                }))
                .child(if self.collapsed.contains(&i) {
                    "▸"
                } else {
                    "▾"
                })
                .child(
                    div()
                        .whitespace_nowrap()
                        .flex_shrink_0()
                        .child(doc.path.clone()),
                )
                .child(format!("+{} −{}", doc.counts.0, doc.counts.1))
                .child(doc.error.clone().unwrap_or_default())
                .child(if doc.staged { "Staged" } else { "Changes" })
                .child(if doc.diff.files().first().is_some_and(|f| f.binary) {
                    "Binary"
                } else {
                    ""
                }),
            Row::Gap(range) => {
                let range = range.clone();
                bar.bg(t.accent())
                    .child(format!("Show {} unchanged lines", range.len()))
                    .cursor_pointer()
                    .on_click(cx.listener(move |v, _, _, cx| {
                        let d = &v.docs[i];
                        v.rows
                            .splice(index..=index, range.clone().map(|n| (i, d.context(n))));
                        cx.notify()
                    }))
            }
            Row::Hunk(h) => {
                let h = *h;
                let mut bar = bar.bg(t.accent()).child(
                    String::from_utf8_lossy(doc.diff.hunk_header(0, h).unwrap_or_default())
                        .trim_end()
                        .to_owned(),
                );
                if self.pending == Some((i, h)) {
                    bar =
                        bar.child("Discard this hunk permanently?")
                            .child(button("Cancel").on_click(cx.listener(|v, _, _, cx| {
                                v.pending = None;
                                cx.notify()
                            })))
                            .child(
                                button("Confirm discard")
                                    .text_color(t.destructive())
                                    .on_click(cx.listener(move |v, _, _, cx| {
                                        v.reload(Some((i, h, true)), cx)
                                    })),
                            );
                } else if !self.busy && self.draft.is_none() {
                    bar = bar.child(
                        button(if doc.staged { "Unstage" } else { "Stage" }).on_click(
                            cx.listener(move |v, _, _, cx| v.reload(Some((i, h, false)), cx)),
                        ),
                    );
                    if !doc.staged && doc.bytes.is_some() {
                        bar = bar.child(button("Discard").text_color(t.destructive()).on_click(
                            cx.listener(move |v, _, _, cx| {
                                v.pending = Some((i, h));
                                cx.notify()
                            }),
                        ))
                    }
                }
                bar
            }
            Row::Code(old, new) => {
                let cell = |l: Option<&Line>, left: bool| {
                    let cell = div()
                        .font_family(if cfg!(target_os = "macos") {
                            "Menlo"
                        } else if cfg!(windows) {
                            "Consolas"
                        } else {
                            "DejaVu Sans Mono"
                        })
                        .flex()
                        .flex_1()
                        .min_w_0()
                        .h_full()
                        .items_center()
                        .gap(px(8.))
                        .overflow_hidden()
                        .whitespace_nowrap();
                    let Some(l) = l else { return cell };
                    let color = match l.sign {
                        '-' => t.git_deleted(),
                        '+' => t.git_added(),
                        _ => t.muted_foreground(),
                    };
                    cell.bg(color.opacity(if !self.side || l.sign == ' ' {
                        0.
                    } else {
                        0.11
                    }))
                    .child(
                        div()
                            .flex_shrink_0()
                            .w(px(if self.side { 54. } else { 100. }))
                            .text_color(color)
                            .child(if self.side {
                                format!("{} {}", if left { l.old } else { l.n }, l.sign)
                            } else {
                                let a = if l.sign == '+' {
                                    String::new()
                                } else {
                                    l.old.to_string()
                                };
                                let b = if l.sign == '-' {
                                    String::new()
                                } else {
                                    l.n.to_string()
                                };
                                format!("{a:>5} {b:>5} {}", l.sign)
                            }),
                    )
                    .child(doc.styled(l, &t))
                };
                let mut bar = if comment {
                    bar
                } else if self.side {
                    bar.child(cell(
                        old.as_ref()
                            .or_else(|| new.as_ref().filter(|l| l.sign == ' ')),
                        true,
                    ))
                    .child(cell(new.as_ref(), false))
                } else {
                    let color = if old.is_some() {
                        t.git_deleted()
                    } else {
                        t.git_added()
                    };
                    bar.when(
                        old.is_some() || new.as_ref().is_some_and(|l| l.sign == '+'),
                        |b| b.bg(color.opacity(0.11)),
                    )
                    .child(cell(new.as_ref().or(old.as_ref()), false))
                };
                if let Some(l) = new {
                    let n = l.n;
                    let text = self
                        .note(i, n)
                        .and_then(|k| self.comments[k]["body"].as_str())
                        .unwrap_or("")
                        .to_owned();
                    if comment
                        && let Some((file, line, field, _)) = &self.draft
                        && (*file, *line) == (i, n)
                    {
                        bar = bar
                            .child(div().flex_1().min_w_0().child(field.clone()))
                            .child(
                                button("Save")
                                    .on_click(cx.listener(|v, _, _, cx| v.save_comment(false, cx))),
                            )
                            .child(button("Cancel").on_click(cx.listener(|v, _, w, cx| {
                                v.draft = None;
                                let ret = v
                                    .draft_return_focus
                                    .take()
                                    .unwrap_or_else(|| v.focus.clone());
                                w.focus(&ret, cx);
                                cx.notify()
                            })));
                        if !text.is_empty() {
                            bar = bar.child(
                                button("Delete")
                                    .text_color(t.destructive())
                                    .on_click(cx.listener(|v, _, _, cx| v.save_comment(true, cx))),
                            )
                        }
                    } else if !self.busy && self.draft.is_none() {
                        let note = div()
                            .id("note")
                            .relative()
                            .max_w(px(300.))
                            .truncate()
                            .cursor_pointer()
                            .text_color(t.muted_foreground())
                            .child(if text.is_empty() {
                                "+".into()
                            } else {
                                text.clone()
                            })
                            .on_click(cx.listener(move |v, _, w, cx| {
                                v.open_comment(i, n, text.clone(), Some(w), cx);
                                cx.notify()
                            }));
                        #[cfg(feature = "gate")]
                        let note = note.child(crate::gate_bounds::probe("review-note"));
                        bar = bar.child(note);
                    }
                }
                bar
            }
        }
        .into_any_element()
    }
}
impl Render for Review {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if !self.layout_loaded
            && let Some(shell) = window.root::<crate::WorkbenchShell>().flatten()
        {
            self.layout_loaded = true;
            self.side = shell.read(cx).diff_side();
            self.rebuild()
        }
        let t = OrcaTheme::from_app(cx);
        let insert = self
            .draft
            .as_ref()
            .and_then(|(file, line, _, _)| {
                self.rows
                    .iter()
                    .position(|(f, r)| f == file && matches!(r,Row::Code(_,Some(l)) if l.n==*line))
            })
            .map(|i| i + 1);
        div()
            .size_full()
            .flex()
            .flex_col()
            .bg(t.background())
            .text_color(t.foreground())
            .text_size(px(t.styleguide.subtext_font_px))
            .track_focus(&self.focus)
            .child(
                div()
                    .flex()
                    .gap(px(12.))
                    .p(px(8.))
                    .child(
                        div()
                            .id("mode")
                            .cursor_pointer()
                            .child(
                                orca_ui::primitives::Button::new(
                                    "layout",
                                    if self.side {
                                        "Show unified"
                                    } else {
                                        "Show side by side"
                                    },
                                )
                                .variant(orca_ui::primitives::ButtonVariant::Outline)
                                .size(orca_ui::primitives::ButtonSize::Sm)
                                .build(&t),
                            )
                            .on_click(cx.listener(|v, _, window, cx| {
                                v.side = !v.side;
                                if let Some(shell) =
                                    window.root::<crate::WorkbenchShell>().flatten()
                                {
                                    shell.update(cx, |s, cx| {
                                        s.set_diff_side(v.side);
                                        cx.notify()
                                    })
                                }
                                v.rebuild();
                                cx.notify()
                            })),
                    )
                    .child(
                        div()
                            .id("collapse-all")
                            .cursor_pointer()
                            .child(if self.collapsed.is_empty() {
                                "Collapse all"
                            } else {
                                "Expand all"
                            })
                            .on_click(cx.listener(|v, _, _, cx| {
                                if v.collapsed.is_empty() {
                                    v.collapsed.extend(0..v.docs.len())
                                } else {
                                    v.collapsed.clear()
                                }
                                v.rebuild();
                                cx.notify()
                            })),
                    )
                    .children(
                        [
                            (false, false, "↑ Change"),
                            (false, true, "↓ Change"),
                            (true, false, "↑ File"),
                            (true, true, "↓ File"),
                        ]
                        .map(|(file, next, label)| {
                            div()
                                .id(label)
                                .cursor_pointer()
                                .child(label)
                                .on_click(cx.listener(move |v, _, _, cx| {
                                    let at = v.scroll.logical_scroll_top_index();
                                    let indices =
                                        v.rows.iter().enumerate().filter_map(|(index, (_, r))| {
                                            matches!(
                                                (file, r),
                                                (true, Row::File) | (false, Row::Hunk(_))
                                            )
                                            .then_some(index)
                                        });
                                    let to = if next {
                                        indices
                                            .clone()
                                            .find(|i| *i > at)
                                            .or_else(|| indices.clone().next())
                                    } else {
                                        indices
                                            .clone()
                                            .rev()
                                            .find(|i| *i < at)
                                            .or_else(|| indices.clone().next_back())
                                    };
                                    if let Some(i) = to {
                                        v.scroll.scroll_to_item_strict(i, ScrollStrategy::Top);
                                        cx.notify()
                                    }
                                }))
                        }),
                    )
                    .child(self.message.clone()),
            )
            .child(
                uniform_list("review", self.rows.len() + usize::from(insert.is_some()), {
                    let view = cx.entity();
                    move |range, _, cx| {
                        view.update(cx, |v, cx| {
                            range
                                .map(|i| {
                                    v.row(
                                        i - usize::from(insert.is_some_and(|at| i > at)),
                                        insert == Some(i),
                                        cx,
                                    )
                                })
                                .collect()
                        })
                    }
                })
                .track_scroll(&self.scroll)
                .flex_1(),
            )
    }
}
#[cfg(feature = "headless-render")]
impl Review {
    pub fn fixture(
        root: String,
        paths: Vec<(String, bool)>,
        cx: &mut Context<Self>,
    ) -> Result<Self, String> {
        let mut v = Self::new(
            Target {
                root,
                paths,
                ..Default::default()
            },
            cx,
        );
        v.docs = v.target.load()?.into_iter().map(Arc::new).collect();
        v.rebuild();
        Ok(v)
    }
    pub fn fixture_mode(&mut self, mode: &str, cx: &mut Context<Self>) {
        self.side = mode == "split";
        self.pending = (mode == "discard").then_some((0, 0));
        if mode == "comment" {
            self.open_comment(0, 2, "Should we retry on timeout?".into(), None, cx);
        } else {
            self.draft = None;
        }
        self.rebuild();
        cx.notify()
    }
}
