use super::*;
#[derive(Clone, Copy)]
pub(super) struct Selection {
    anchor: (usize, usize),
    end: (usize, usize),
    left: bool,
}
impl Selection {
    pub fn range(self, row: usize, left: bool, len: usize) -> Option<std::ops::Range<usize>> {
        let a = self.anchor.min(self.end);
        let b = self.anchor.max(self.end);
        if self.left != left || row < a.0 || row > b.0 {
            return None;
        }
        Some(if row == a.0 { a.1.min(len) } else { 0 }..if row == b.0 { b.1.min(len) } else { len })
    }
    fn copy(self, rows: &[(usize, Row)], side: bool) -> String {
        rows.iter()
            .enumerate()
            .filter_map(|(i, (_, row))| {
                let Row::Code(a, b) = row else { return None };
                let line = if !side {
                    a.as_ref().or(b.as_ref())
                } else if self.left {
                    a.as_ref().or_else(|| b.as_ref().filter(|l| l.sign == ' '))
                } else {
                    b.as_ref()
                }?;
                Some((
                    line.offset,
                    line.text.get(self.range(i, self.left, line.text.len())?)?,
                ))
            })
            .enumerate()
            .fold(String::new(), |mut out, (i, (offset, text))| {
                if i > 0 && offset == 0 {
                    out.push('\n')
                }
                out.push_str(text);
                out
            })
    }
}
impl Review {
    pub(super) fn selectable(
        &self,
        text: StyledText,
        row: usize,
        left: bool,
        base: usize,
        cx: &Context<Self>,
    ) -> Div {
        let down = text.layout().clone();
        let drag = down.clone();
        div()
            .flex_shrink_0()
            .cursor_text()
            .relative()
            .children(probe("review-text"))
            .child(text)
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(move |v, event: &MouseDownEvent, w, cx| {
                    let anchor = (
                        row,
                        base + down
                            .index_for_position(event.position)
                            .unwrap_or_else(|i| i),
                    );
                    v.selection = Some(Selection {
                        anchor,
                        end: anchor,
                        left,
                    });
                    w.focus(&v.focus, cx);
                    cx.notify()
                }),
            )
            .on_mouse_move(cx.listener(move |v, event: &MouseMoveEvent, _, cx| {
                if event.pressed_button == Some(MouseButton::Left)
                    && let Some(s) = &mut v.selection
                    && s.left == left
                    && v.rows[s.anchor.0].0 == v.rows[row].0
                {
                    let end = (
                        row,
                        base + drag
                            .index_for_position(event.position)
                            .unwrap_or_else(|i| i),
                    );
                    if s.end != end {
                        s.end = end;
                        cx.notify()
                    }
                }
            }))
    }
    pub(super) fn copy_key(
        &mut self,
        event: &KeyDownEvent,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let k = &event.keystroke;
        if k.key == "f7" && self.draft.is_none() {
            self.jump(k.modifiers.alt, !k.modifiers.shift, cx);
            cx.stop_propagation();
            return;
        }
        let primary = if cfg!(target_os = "macos") {
            k.modifiers.platform
        } else {
            k.modifiers.control
        };
        if primary
            && k.key == "c"
            && self.draft.is_none()
            && let Some(s) = self.selection
        {
            let text = s.copy(&self.rows, self.side);
            if !text.is_empty() {
                #[cfg(not(feature = "gate"))]
                cx.write_to_clipboard(ClipboardItem::new_string(text));
                #[cfg(feature = "gate")]
                {
                    self.test_copy = text;
                }
                cx.stop_propagation()
            }
        }
    }
}
#[cfg(test)]
mod tests {
    use super::{Document, Selection, diff};
    #[test]
    fn copy_excludes_gutters_and_other_side() {
        let mut parser = diff::Parser::new(Default::default());
        parser.feed(b"diff --git a/x b/x\n--- a/x\n+++ b/x\n@@ -1,2 +1,2 @@\n-old\r\n-before\n+new\r\n+after\n\\ No newline at end of file\n");
        let doc = Document::new(
            "x".into(),
            false,
            parser.finish(),
            Some(b"new\r\nafter".to_vec()),
        );
        let mut rows = vec![];
        doc.append(0, true, &mut rows);
        let s = Selection {
            anchor: (2, 1),
            end: (3, 3),
            left: false,
        };
        assert_eq!(s.copy(&rows, true), "ew\naft");
        assert_eq!(Selection { left: true, ..s }.copy(&rows, true), "ld\nbef");
    }
}
