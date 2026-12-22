//! One code row as a single element: a diff draws dozens per frame, and a div tree per row is slow.

use super::*;

const NOTE: f32 = 20.;
const GAP: f32 = 8.;

pub(super) struct Cell {
    pub background: Option<Hsla>,
    pub color: Hsla,
    pub gutter: String,
    pub text: SharedString,
    pub runs: Vec<TextRun>,
    /// Byte offset of `text` in its line, when the row shows a part of it.
    pub base: usize,
    pub left: bool,
}

pub(super) struct CodeRow {
    pub view: Entity<Review>,
    pub index: usize,
    pub file: usize,
    pub background: Option<Hsla>,
    /// The line a comment starts on, when this row offers the "+" control.
    pub note: Option<usize>,
    pub muted: Hsla,
    pub side: bool,
    /// How far the code is scrolled left.
    pub scroll: f32,
    /// One cell, or the old and new cells side by side. `None` is an empty side.
    pub cells: Vec<Option<Cell>>,
}

struct Shaped {
    bounds: Bounds<Pixels>,
    gutter: ShapedLine,
    text: ShapedLine,
    /// Where the glyphs start; left of `clip` when scrolled sideways.
    origin: Point<Pixels>,
    clip: Bounds<Pixels>,
    hitbox: Hitbox,
}

pub(super) struct Prepared {
    row: Hitbox,
    note: Option<(Hitbox, ShapedLine)>,
    cells: Vec<Option<Shaped>>,
}

impl Element for CodeRow {
    type RequestLayoutState = ();
    type PrepaintState = Prepared;

    fn id(&self) -> Option<ElementId> {
        None
    }

    fn source_location(&self) -> Option<&'static core::panic::Location<'static>> {
        None
    }

    fn request_layout(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        window: &mut Window,
        cx: &mut App,
    ) -> (LayoutId, ()) {
        let mut style = Style::default();
        style.size.width = relative(1.).into();
        style.size.height = px(LINE).into();
        (window.request_layout(style, [], cx), ())
    }

    fn prepaint(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        bounds: Bounds<Pixels>,
        (): &mut (),
        window: &mut Window,
        _: &mut App,
    ) -> Prepared {
        let style = window.text_style();
        let size = style.font_size.to_pixels(window.rem_size());
        let shape = |window: &mut Window, text: SharedString, runs: &[TextRun]| {
            window.text_system().shape_line(text, size, runs, None)
        };
        window.with_content_mask(Some(ContentMask { bounds }), |window| {
            let row = window.insert_hitbox(bounds, HitboxBehavior::Normal);
            let note = self.note.map(|n| {
                let area = Bounds::new(bounds.origin, gpui::size(px(NOTE), bounds.size.height));
                probe_bounds("review-note", area);
                probe_bounds(&format!("review-note-{n}"), area);
                let mut run = style.to_run(1);
                run.color = self.muted;
                let plus = shape(window, "+".into(), &[run]);
                (window.insert_hitbox(area, HitboxBehavior::Normal), plus)
            });
            let count = self.cells.len() as f32;
            let width = (bounds.size.width - px(NOTE + GAP * count)) / count;
            let gutter_width = px(if self.side { 54. } else { 100. });
            let cells = self
                .cells
                .iter_mut()
                .enumerate()
                .map(|(at, cell)| {
                    let cell = cell.as_mut()?;
                    let left = bounds.left() + px(NOTE + GAP) + (width + px(GAP)) * at as f32;
                    let cell_bounds = Bounds::new(
                        point(left, bounds.top()),
                        gpui::size(width, bounds.size.height),
                    );
                    let run = orca_editor::text_run(cell.gutter.len(), cell.color);
                    let gutter = shape(window, std::mem::take(&mut cell.gutter).into(), &[run]);
                    let code = left + gutter_width + px(GAP);
                    let clip = Bounds::from_corners(
                        point(code, bounds.top()),
                        point(cell_bounds.right().max(code), bounds.bottom()),
                    );
                    let text = shape(window, cell.text.clone(), &cell.runs);
                    let origin =
                        point(code + px(cell.base as f32 * 8. - self.scroll), bounds.top());
                    let area =
                        Bounds::new(origin, gpui::size(text.width().ceil(), bounds.size.height));
                    probe_bounds("review-text", area);
                    let mask = ContentMask {
                        bounds: clip.intersect(&cell_bounds),
                    };
                    let hitbox = window.with_content_mask(Some(mask), |window| {
                        window.insert_hitbox(area, HitboxBehavior::Normal)
                    });
                    Some(Shaped {
                        bounds: cell_bounds,
                        gutter,
                        text,
                        origin,
                        clip,
                        hitbox,
                    })
                })
                .collect();
            Prepared { row, note, cells }
        })
    }

    fn paint(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        bounds: Bounds<Pixels>,
        (): &mut (),
        prepared: &mut Prepared,
        window: &mut Window,
        cx: &mut App,
    ) {
        let height = bounds.size.height;
        window.with_content_mask(Some(ContentMask { bounds }), |window| {
            if let Some(color) = self.background {
                window.paint_quad(fill(bounds, color));
            }
            if let Some((hitbox, plus)) = &prepared.note {
                if prepared.row.is_hovered(window) {
                    let _ = plus.paint(hitbox.origin, height, TextAlign::Left, None, window, cx);
                }
                window.set_cursor_style(CursorStyle::PointingHand, hitbox);
                self.note_events(hitbox.clone(), window);
                repaint_on_hover(prepared.row.clone(), window);
            }
            for (cell, shaped) in self.cells.iter().zip(&prepared.cells) {
                let (Some(cell), Some(shaped)) = (cell, shaped) else {
                    continue;
                };
                window.with_content_mask(
                    Some(ContentMask {
                        bounds: shaped.bounds,
                    }),
                    |window| {
                        if let Some(color) = cell.background {
                            window.paint_quad(fill(shaped.bounds, color));
                        }
                        let _ = shaped.gutter.paint(
                            shaped.bounds.origin,
                            height,
                            TextAlign::Left,
                            None,
                            window,
                            cx,
                        );
                        window.with_content_mask(
                            Some(ContentMask {
                                bounds: shaped.clip,
                            }),
                            |window| {
                                let (line, at) = (&shaped.text, shaped.origin);
                                let _ = line.paint_background(
                                    at,
                                    height,
                                    TextAlign::Left,
                                    None,
                                    window,
                                    cx,
                                );
                                let _ = line.paint(at, height, TextAlign::Left, None, window, cx);
                            },
                        );
                    },
                );
                window.set_cursor_style(CursorStyle::IBeam, &shaped.hitbox);
                self.text_events(cell, shaped, window);
            }
        });
    }
}

/// The "+" control is drawn only while its row is hovered, so crossing the row edge repaints.
fn repaint_on_hover(row: Hitbox, window: &mut Window) {
    let (hovered, view) = (row.is_hovered(window), window.current_view());
    window.on_mouse_event(move |_: &MouseMoveEvent, phase, window, cx| {
        if phase == DispatchPhase::Bubble && row.is_hovered(window) != hovered {
            cx.notify(view);
        }
    });
}

impl CodeRow {
    fn note_events(&self, hitbox: Hitbox, window: &mut Window) {
        let (Some(n), file) = (self.note, self.file) else {
            return;
        };
        let (view, over) = (self.view.clone(), hitbox.clone());
        window.on_mouse_event(move |e: &MouseDownEvent, phase, window, cx| {
            if phase == DispatchPhase::Bubble
                && e.button == MouseButton::Left
                && over.is_hovered(window)
            {
                view.update(cx, |v, _| v.drag_note = Some((file, n)));
            }
        });
        let view = self.view.clone();
        window.on_mouse_event(move |e: &MouseUpEvent, phase, window, cx| {
            if phase == DispatchPhase::Bubble
                && e.button == MouseButton::Left
                && hitbox.is_hovered(window)
            {
                view.update(cx, |v, cx| v.finish_note(file, n, window, cx));
            }
        });
    }

    fn text_events(&self, cell: &Cell, shaped: &Shaped, window: &mut Window) {
        let (row, left, base, x) = (self.index, cell.left, cell.base, shaped.origin.x);
        let index =
            move |line: &ShapedLine, at: Pixels| line.index_for_x(at - x).unwrap_or(line.len());
        let (view, line, hitbox) = (
            self.view.clone(),
            shaped.text.clone(),
            shaped.hitbox.clone(),
        );
        window.on_mouse_event(move |e: &MouseDownEvent, phase, window, cx| {
            if phase == DispatchPhase::Bubble
                && e.button == MouseButton::Left
                && hitbox.is_hovered(window)
            {
                let at = base + index(&line, e.position.x);
                view.update(cx, |v, cx| v.press((row, at), left, window, cx));
            }
        });
        let (view, line, hitbox) = (
            self.view.clone(),
            shaped.text.clone(),
            shaped.hitbox.clone(),
        );
        window.on_mouse_event(move |e: &MouseMoveEvent, phase, window, cx| {
            if phase == DispatchPhase::Bubble
                && e.pressed_button == Some(MouseButton::Left)
                && hitbox.is_hovered(window)
            {
                let at = base + index(&line, e.position.x);
                view.update(cx, |v, cx| v.drag_select((row, at), left, cx));
            }
        });
    }
}

fn probe_bounds(_id: &str, _bounds: Bounds<Pixels>) {
    #[cfg(feature = "gate")]
    if std::env::var_os("GATE_JOURNEY").is_some() {
        crate::gate_bounds::record(_id, _bounds);
    }
}
