use super::*;

pub(super) struct Sticky(pub Entity<Review>, pub Option<usize>);
impl UniformListDecoration for Sticky {
    fn compute(
        &self,
        range: std::ops::Range<usize>,
        _: Bounds<Pixels>,
        _: Point<Pixels>,
        _: Pixels,
        _: usize,
        _: &mut Window,
        cx: &mut App,
    ) -> AnyElement {
        self.0.update(cx, |v, cx| {
            let at = data_index(range.start, self.1);
            if let Some(index) = v
                .rows
                .iter()
                .take(at + 1)
                .rposition(|(_, r)| matches!(r, Row::File))
                && index < at
            {
                return div()
                    .id("sticky")
                    .w_full()
                    .child(v.row(index, cx))
                    .into_any_element();
            }
            div().into_any_element()
        })
    }
}
impl Review {
    pub(super) fn jump(&mut self, file: bool, next: bool, cx: &mut Context<Self>) {
        let at = data_index(self.top_row(), self.draft_at()) + usize::from(!file);
        let indices = self.rows.iter().enumerate().filter_map(|(index, (_, r))| {
            matches!((file, r), (true, Row::File) | (false, Row::Hunk(_))).then_some(index)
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
            self.scroll
                .scroll_to_item_strict(i.saturating_sub(usize::from(!file)), ScrollStrategy::Top);
            cx.notify()
        }
    }
    pub(super) fn files(&self, cx: &Context<Self>) -> impl IntoElement {
        div()
            .id("review-files")
            .max_h(px(180.))
            .overflow_y_scroll()
            .children(
                self.docs
                    .iter()
                    .enumerate()
                    .filter(|(_, d)| d.error.is_some() || !d.diff.files().is_empty())
                    .map(|(i, d)| {
                        div()
                            .id(("file", i))
                            .cursor_pointer()
                            .child(format!("{}  +{} −{}", d.path, d.counts.0, d.counts.1))
                            .on_click(cx.listener(move |v, _, _, cx| {
                                v.show_files = false;
                                v.collapsed.remove(&i);
                                v.rebuild();
                                if let Some(index) = v.rows.iter().position(|(file, _)| *file == i)
                                {
                                    v.scroll.scroll_to_item_strict(index, ScrollStrategy::Top)
                                }
                                cx.notify()
                            }))
                    }),
            )
    }
    pub(super) fn open(&self, i: usize, cx: &mut Context<Self>) {
        if let Some(tabs) = &self.tabs {
            let file = self.target.file(&self.docs[i].path);
            let _ = tabs.update(cx, |tabs, cx| {
                tabs.open_file(
                    file.path,
                    self.target.workspace.clone().into(),
                    file.root,
                    file.host,
                    cx,
                )
            });
        }
    }
}
impl Review {
    pub(super) fn stage_file(&mut self, i: usize, cx: &mut Context<Self>) {
        use crate::right_sidebar::ScAction;
        if self.busy || self.target.host.is_some() {
            return;
        }
        let Some(panel) = &self.panel else { return };
        let root = std::path::Path::new(&self.target.root);
        let doc = &self.docs[i];
        let _ = panel.update(cx, |p, cx| {
            if p.remote.is_none()
                && p.explorer.root.as_deref() == Some(root)
                && p.source_control.repo_root.as_deref() == Some(root)
            {
                p.run(
                    if doc.staged {
                        ScAction::UnstageFile(doc.path.clone())
                    } else {
                        ScAction::StageFile(doc.path.clone())
                    },
                    cx,
                );
            }
        });
    }
}
fn data_index(index: usize, insert: Option<usize>) -> usize {
    match insert {
        Some(at) if index >= at => index.saturating_sub(2).max(at - 1),
        _ => index,
    }
}
impl Review {
    pub(super) fn top_row(&self) -> usize {
        (-f32::from(self.scroll.0.borrow().base_handle.offset().y) / 18.) as usize
    }
}

pub(super) struct Anchor {
    file: usize,
    row: Row,
    top: usize,
}
impl Review {
    pub(super) fn anchor(&self) -> Option<Anchor> {
        let top = self.top_row();
        if top == 0 {
            return None;
        }
        let (file, row) = self.rows.get(data_index(top, self.draft_at()))?;
        Some(Anchor {
            file: *file,
            row: row.clone(),
            top,
        })
    }
    pub(super) fn restore_anchor(&self, anchor: Option<Anchor>) {
        let Some(Anchor { file, row, top }) = anchor else {
            return;
        };
        let first = self.rows.partition_point(|(i, _)| *i < file);
        if self.rows.get(first).is_none_or(|(i, _)| *i != file) {
            return;
        }
        let mut at = first;
        for (index, (_, candidate)) in self
            .rows
            .iter()
            .enumerate()
            .skip(first)
            .take_while(|(_, (i, _))| *i == file)
        {
            let found = match (&row, candidate) {
                (Row::File, Row::File) => true,
                (Row::Hunk(a), Row::Hunk(b)) | (Row::Note(a), Row::Note(b)) => a == b,
                (Row::Gap(a), Row::Gap(b)) => b.contains(&a.start),
                (Row::Gap(a), Row::Code(_, Some(l))) => l.n == a.start,
                (Row::Code(_, Some(l)), Row::Gap(gap)) => gap.contains(&l.n),
                (Row::Code(a, b), Row::Code(c, d)) => {
                    let pair = if let Some(new) = b {
                        d.as_ref().map(|l| (new, l))
                    } else {
                        a.as_ref().zip(c.as_ref())
                    };
                    if let Some((old, new)) = pair
                        && old.n == new.n
                        && new.offset <= old.offset
                    {
                        at = index;
                        old.offset == new.offset
                    } else {
                        false
                    }
                }
                _ => false,
            };
            if found {
                at = index;
                break;
            }
        }
        if self.draft_at().is_some_and(|insert| insert <= at) {
            at += 2
        }
        if at != top {
            let state = self.scroll.0.borrow();
            let mut offset = state.base_handle.offset();
            offset.y += px((top as f32 - at as f32) * 18.);
            state.base_handle.set_offset(offset);
        }
    }
}
