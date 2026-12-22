mod backend;
mod comments;
mod navigation;
mod refresh;
mod selection;
mod watch;
mod wrap;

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
    tabs: Option<WeakEntity<TabGroupTreeView>>,
    wrap: bool,
    width: std::rc::Rc<std::cell::Cell<f32>>,
    horizontal: f32,
    longest: usize,
    show_files: bool,
    panel: Option<WeakEntity<crate::right_sidebar::RightSidebarView>>,
    docs: Vec<Arc<Document>>,
    rows: Vec<(usize, Row)>,
    collapsed: std::collections::HashSet<usize>,
    expanded: std::collections::HashMap<usize, Vec<std::ops::Range<usize>>>,
    notes: std::collections::BTreeMap<(usize, usize), usize>,
    last_good: std::collections::HashMap<usize, Arc<Document>>,
    layout_loaded: bool,
    side: bool,
    selection: Option<selection::Selection>,
    #[cfg(feature = "gate")]
    test_copy: String,
    pending: Option<(usize, usize)>,
    message: String,
    watchers: Vec<Task<()>>,
    dirty: bool,
    busy: bool,
    mapped: std::collections::HashMap<String, (usize, usize)>,
    comments: Vec<Value>,
    drag_note: Option<(usize, usize)>,
    draft_start: Option<usize>,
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
        let tabs = cx.weak_entity();
        let view = cx.new(|cx| {
            let mut v = Review::new(target, cx);
            v.tabs = Some(tabs);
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
        if self.rows.iter().any(|(_,r)|matches!(r,Row::Code(_,Some(l)) if l.colors.get().is_some_and(|c|c.iter().any(|id|*id!=0)))){out.push_str("[colored]")}
        if !self.test_copy.is_empty() {
            out.push_str(&format!("[copied:{}]", self.test_copy))
        }
        if !self.busy {
            out.push_str("[ready]")
        }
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
                Row::Note(n) => {
                    if let Some(k) = self.note(*id, *n) {
                        let (a, b) = self.range_for(&self.comments[k]);
                        out.push_str(&format!("[note:{a}-{b}]"));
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
            tabs: None,
            wrap: false,
            width: Default::default(),
            horizontal: 0.,
            longest: 0,
            show_files: false,
            panel: None,
            docs: Default::default(),
            rows: vec![],
            expanded: Default::default(),
            notes: Default::default(),
            last_good: Default::default(),
            collapsed: Default::default(),
            layout_loaded: false,
            side: false,
            selection: None,
            #[cfg(feature = "gate")]
            test_copy: String::new(),
            pending: None,
            message: String::new(),
            watchers: vec![],
            dirty: false,
            busy: false,
            mapped: Default::default(),
            comments: vec![],
            drag_note: None,
            draft_start: None,
            draft: None,
            draft_return_focus: None,
            draft_window: None,
            focus: cx.focus_handle(),
            scroll: UniformListScrollHandle::new(),
        }
    }
    fn rebuild(&mut self) {
        self.selection = None;
        self.rows.clear();
        self.index_notes();
        for i in 0..self.docs.len() {
            let d = &self.docs[i];
            let has_notes = self.notes.range((i, 0)..=(i, usize::MAX)).next().is_some();
            if d.error.is_none() && d.diff.files().is_empty() && !has_notes {
                continue;
            }
            if self.collapsed.contains(&i) {
                self.rows.push((i, Row::File));
                continue;
            }
            let start = self.rows.len();
            d.append(i, self.side, &mut self.rows);
            if has_notes || self.expanded.contains_key(&i) {
                self.restore_context(i, start);
            }
        }
        self.wrap_rows();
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
            Row::Note(n) => {
                let n = *n;
                let text = self
                    .note(i, n)
                    .and_then(|k| self.comments[k]["body"].as_str())
                    .unwrap_or_default()
                    .to_owned();
                let start = self
                    .note(i, n)
                    .map(|k| self.range_for(&self.comments[k]).0)
                    .unwrap_or(n);
                bar.bg(t.muted())
                    .child(if start < n {
                        format!("Lines {start}–{n}")
                    } else {
                        format!("Line {n}")
                    })
                    .child(div().flex_1().truncate().child(text.clone()))
                    .child(button("Edit").on_click(cx.listener(move |v, _, w, cx| {
                        if v.draft.is_none() && !v.busy {
                            v.open_comment(i, n, text.clone(), Some(w), cx);
                            cx.notify()
                        }
                    })))
            }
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
                        .min_w_0()
                        .truncate()
                        .child(doc.path.clone()),
                )
                .child(format!("+{} −{}", doc.counts.0, doc.counts.1))
                .when(doc.bytes.is_some() && !doc.staged, |b| {
                    b.child(
                        button("Open in editor").on_click(cx.listener(move |v, _, _, cx| {
                            cx.stop_propagation();
                            v.open(i, cx)
                        })),
                    )
                })
                .when(
                    self.panel.is_some() && self.target.host.is_none() && doc.error.is_none(),
                    |bar| {
                        bar.child(
                            button(if doc.staged {
                                "Unstage file"
                            } else {
                                "Stage file"
                            })
                            .on_click(cx.listener(
                                move |v, _, _, cx| {
                                    cx.stop_propagation();
                                    v.stage_file(i, cx)
                                },
                            )),
                        )
                    },
                )
                .child(doc.status())
                .when(doc.unterminated, |b| b.child("No final newline"))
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
                        v.expanded.entry(i).or_default().push(range.clone());
                        v.rebuild();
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
                    let (slice, base) = self.visible_text(l);
                    let l = slice.as_ref().unwrap_or(l);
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
                            .child(if l.offset > 0 {
                                String::new()
                            } else if self.side {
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
                    .child(
                        div().flex_1().min_w_0().overflow_hidden().flex().child(
                            self.selectable(
                                doc.styled(
                                    l,
                                    &t,
                                    self.selection
                                        .and_then(|s| s.range(index, left, base + l.text.len()))
                                        .map(|r| {
                                            r.start.saturating_sub(base)..r.end.saturating_sub(base)
                                        }),
                                ),
                                index,
                                left,
                                base,
                                cx,
                            )
                            .ml(px(base as f32 * 8. - self.horizontal)),
                        ),
                    )
                };
                let mut bar = bar;
                if !comment
                    && (self.busy
                        || self.draft.is_some()
                        || new.as_ref().is_none_or(|l| l.offset != 0))
                {
                    bar = bar.child(div().w(px(20.)).flex_shrink_0());
                }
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
                    } else if l.offset == 0 && !self.busy && self.draft.is_none() {
                        let note = div()
                            .id("note")
                            .relative()
                            .w(px(20.))
                            .flex_shrink_0()
                            .cursor_pointer()
                            .text_color(t.muted_foreground())
                            .child("+")
                            .on_mouse_down(
                                MouseButton::Left,
                                cx.listener(move |v, _, _, _| v.drag_note = Some((i, n))),
                            )
                            .on_mouse_up(
                                MouseButton::Left,
                                cx.listener(move |v, _, w, cx| {
                                    if let Some((file, start)) = v.drag_note.take()
                                        && file == i
                                    {
                                        let end = start.max(n);
                                        let initial = v
                                            .note(i, end)
                                            .and_then(|k| v.comments[k]["body"].as_str())
                                            .unwrap_or_default()
                                            .to_owned();
                                        v.open_comment(i, end, initial, Some(w), cx);
                                        v.draft_start = Some(start.min(n));
                                        cx.notify()
                                    }
                                }),
                            );
                        #[cfg(feature = "gate")]
                        let note = note
                            .child(crate::gate_bounds::probe("review-note"))
                            .child(crate::gate_bounds::probe(format!("review-note-{n}")));
                        bar = bar.child(note);
                    }
                }
                if comment {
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
                }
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
        let width = self.width.clone();
        let view = cx.weak_entity();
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
            .on_scroll(cx.listener(Self::wheel))
            .child(
                canvas(
                    move |bounds, _, cx| {
                        if width.replace(bounds.size.width.into()) != f32::from(bounds.size.width) {
                            cx.defer(move |cx| {
                                let _ = view.update(cx, |v, cx| {
                                    if v.wrap {
                                        v.rebuild();
                                        cx.notify()
                                    }
                                });
                            });
                        }
                    },
                    |_, _, _, _| {},
                )
                .absolute()
                .size_full(),
            )
            .on_key_down(cx.listener(Self::copy_key))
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
                            .relative()
                            .children(probe("review-collapse"))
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
                                .relative()
                                .children(probe(label))
                                .cursor_pointer()
                                .child(label)
                                .on_click(cx.listener(move |v, _, _, cx| v.jump(file, next, cx)))
                        }),
                    )
                    .child(
                        div()
                            .id("files")
                            .child("Files")
                            .cursor_pointer()
                            .on_click(cx.listener(|v, _, _, cx| {
                                v.show_files = !v.show_files;
                                cx.notify()
                            })),
                    )
                    .child(
                        div()
                            .id("wrap")
                            .cursor_pointer()
                            .child(if self.wrap { "Wrap on" } else { "Wrap off" })
                            .on_click(cx.listener(|v, _, _, cx| {
                                v.wrap = !v.wrap;
                                v.horizontal = 0.;
                                v.rebuild();
                                cx.notify()
                            })),
                    )
                    .when(!self.comments.is_empty(), |bar| {
                        bar.child(
                            div()
                                .id("copy-notes")
                                .child("Copy notes")
                                .cursor_pointer()
                                .on_click(cx.listener(|v, _, _, cx| v.copy_notes(cx))),
                        )
                    })
                    .child(self.message.clone()),
            )
            .when(self.show_files, |el| el.child(self.files(cx)))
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
                .with_decoration(navigation::Sticky(cx.entity(), insert))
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

#[cfg(feature = "gate")]
mod gate;

fn probe(_name: &str) -> Option<AnyElement> {
    #[cfg(feature = "gate")]
    if std::env::var_os("GATE_JOURNEY").is_some() {
        return Some(crate::gate_bounds::probe(_name));
    }
    None
}
