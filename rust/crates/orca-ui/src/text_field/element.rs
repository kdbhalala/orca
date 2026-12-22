//! Custom GPUI element for `TextField`: shaping, wrapping, scrolling, selection,
//! IME underline, static caret (zero idle CPU), and hit testing.

use std::cell::RefCell;
use std::ops::Range;
use std::rc::Rc;

use gpui::{
    App, Bounds, ContentMask, Element, ElementId, Entity, FocusHandle, Font, GlobalElementId, Hsla,
    InspectorElementId, LayoutId, Pixels, Point, SharedString, Style, TextAlign, TextRun,
    UnderlineStyle, Window, WrappedLine, fill, point, px, size,
};

use super::{TextField, register_input_handler};

#[derive(Clone)]
pub(crate) struct FieldLayout {
    pub viewport: Bounds<Pixels>,
    pub origin: Point<Pixels>,
    pub line_height: Pixels,
    pub content_height: Pixels,
    pub wrapped: Option<Rc<Vec<WrappedLine>>>,
    pub line_byte_starts: Vec<usize>,
    pub multiline: bool,
}

impl FieldLayout {
    /// Maps a screen point to a byte offset in `display_text()`.
    pub fn byte_index_for_point(&self, pos: Point<Pixels>) -> usize {
        let local_x = pos.x - self.origin.x;
        let local_y = (pos.y - self.origin.y).max(px(0.0));
        let Some(lines) = &self.wrapped else {
            return 0;
        };
        if lines.is_empty() {
            return 0;
        }
        if !self.multiline {
            let line = &lines[0];
            return line.unwrapped_layout.closest_index_for_x(local_x);
        }
        let mut y = px(0.0);
        for (i, line) in lines.iter().enumerate() {
            let rows = line.wrap_boundaries.len() + 1;
            let h = self.line_height * rows as f32;
            let is_last = i + 1 == lines.len();
            if local_y < y + h || is_last {
                let rel = point(local_x.max(px(0.0)), (local_y - y).max(px(0.0)));
                let idx = line
                    .closest_index_for_position(rel, self.line_height)
                    .unwrap_or_else(|n| n);
                return self.line_byte_starts[i] + idx;
            }
            y += h;
        }
        0
    }

    /// Computes screen bounds for a byte range in `display_text()` (for IME candidate window).
    pub fn bounds_for_bytes(&self, range: Range<usize>) -> Bounds<Pixels> {
        let caret_pos = self.point_for_byte(range.start);
        let end_pos = self.point_for_byte(range.end);
        let width = if (end_pos.y - caret_pos.y).abs() < px(1.0) {
            (end_pos.x - caret_pos.x).max(px(1.5))
        } else {
            px(1.5)
        };
        Bounds::new(caret_pos, size(width, self.line_height))
    }

    fn point_for_byte(&self, byte_idx: usize) -> Point<Pixels> {
        let Some(lines) = &self.wrapped else {
            return self.origin;
        };
        if lines.is_empty() {
            return self.origin;
        }
        if !self.multiline {
            let x = lines[0].unwrapped_layout.x_for_index(byte_idx);
            return point(self.origin.x + x, self.origin.y);
        }
        let mut y = px(0.0);
        for (i, line) in lines.iter().enumerate() {
            let start = self.line_byte_starts[i];
            let end = start + line.len();
            let is_last = i + 1 == lines.len();
            if byte_idx <= end || is_last {
                let local = byte_idx.saturating_sub(start).min(line.len());
                let pos = line
                    .position_for_index(local, self.line_height)
                    .unwrap_or(point(px(0.0), px(0.0)));
                return point(self.origin.x + pos.x, self.origin.y + y + pos.y);
            }
            y += self.line_height * (line.wrap_boundaries.len() + 1) as f32;
        }
        self.origin
    }
}

pub(crate) struct TextFieldElement {
    pub entity: Entity<TextField>,
    pub focus: FocusHandle,
    pub text: SharedString,
    pub placeholder: bool,
    pub font: Font,
    pub font_size: Pixels,
    pub line_height: Pixels,
    pub text_color: Hsla,
    pub selection_color: Hsla,
    pub caret_color: Hsla,
    pub focused: bool,
    pub disabled: bool,
    pub multiline: bool,
    pub max_lines: usize,
    pub selection: Range<usize>,
    pub caret: usize,
    pub marked: Option<Range<usize>>,
    pub scroll_x: Pixels,
    pub scroll_y: Pixels,
    pub scroll_to_caret: bool,
    pub layout_slot: Rc<RefCell<Option<FieldLayout>>>,
}

pub(crate) struct PrepaintState {
    layout: FieldLayout,
    selection_rects: Vec<Bounds<Pixels>>,
    caret_rect: Option<Bounds<Pixels>>,
}

impl Element for TextFieldElement {
    type RequestLayoutState = ();
    type PrepaintState = PrepaintState;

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
    ) -> (LayoutId, Self::RequestLayoutState) {
        let mut style = Style::default();
        style.size.width = gpui::relative(1.0).into();
        style.flex_grow = 1.0;
        style.flex_shrink = 1.0;
        style.min_size.width = px(0.0).into();
        if self.multiline {
            let max_h = self.line_height * self.max_lines as f32;
            let content_lines = if self.placeholder {
                2
            } else {
                self.text.split('\n').count().clamp(2, self.max_lines)
            };
            style.size.height = (self.line_height * content_lines as f32).min(max_h).into();
        } else {
            style.size.height = self.line_height.into();
        }
        (window.request_layout(style, [], cx), ())
    }

    fn prepaint(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        bounds: Bounds<Pixels>,
        _: &mut Self::RequestLayoutState,
        window: &mut Window,
        _: &mut App,
    ) -> Self::PrepaintState {
        let text_system = window.text_system();
        let wrap_width = self.multiline.then(|| bounds.size.width.max(px(16.0)));
        let mut wrapped = Vec::new();
        let mut line_byte_starts = Vec::new();
        let mut total_rows = 0usize;
        let mut byte_offset = 0usize;

        for part in self.text.split('\n') {
            let len = part.len();
            let runs = build_runs(
                len,
                byte_offset,
                &self.font,
                self.text_color,
                if self.placeholder {
                    None
                } else {
                    self.marked.as_ref()
                },
            );
            let lines = text_system
                .shape_text(
                    SharedString::from(part.to_owned()),
                    self.font_size,
                    &runs,
                    wrap_width,
                    None,
                )
                .unwrap_or_default();
            if let Some(line) = lines.into_iter().next() {
                total_rows += line.wrap_boundaries.len() + 1;
                wrapped.push(line);
                line_byte_starts.push(byte_offset);
            } else {
                total_rows += 1;
                line_byte_starts.push(byte_offset);
            }
            byte_offset += len + 1;
        }
        let content_height = self.line_height * total_rows.max(1) as f32;
        let mut scroll_x = self.scroll_x;
        let mut scroll_y = self.scroll_y;

        if self.multiline {
            let max_y = (content_height - bounds.size.height).max(px(0.0));
            scroll_y = scroll_y.clamp(px(0.0), max_y);
        } else if let Some(first) = wrapped.first() {
            let max_x = (first.unwrapped_layout.width - bounds.size.width + px(2.0)).max(px(0.0));
            scroll_x = scroll_x.clamp(px(0.0), max_x);
            if self.scroll_to_caret {
                let caret_x = if self.placeholder {
                    px(0.0)
                } else {
                    first.unwrapped_layout.x_for_index(self.caret)
                };
                if caret_x < scroll_x {
                    scroll_x = (caret_x - px(4.0)).max(px(0.0));
                } else if caret_x > scroll_x + bounds.size.width - px(2.0) {
                    scroll_x = (caret_x - bounds.size.width + px(6.0)).clamp(px(0.0), max_x);
                }
            }
        }

        let origin = point(bounds.origin.x - scroll_x, bounds.origin.y - scroll_y);
        let mut layout = FieldLayout {
            viewport: bounds,
            origin,
            line_height: self.line_height,
            content_height,
            wrapped: Some(Rc::new(wrapped)),
            line_byte_starts,
            multiline: self.multiline,
        };

        if self.multiline && self.scroll_to_caret {
            let caret_byte = if self.placeholder { 0 } else { self.caret };
            let caret_pos = layout.point_for_byte(caret_byte);
            let max_y = (content_height - bounds.size.height).max(px(0.0));
            if caret_pos.y < bounds.origin.y {
                let delta = bounds.origin.y - caret_pos.y;
                scroll_y = (scroll_y - delta).max(px(0.0));
            } else if caret_pos.y + self.line_height > bounds.origin.y + bounds.size.height {
                let delta = caret_pos.y + self.line_height - (bounds.origin.y + bounds.size.height);
                scroll_y = (scroll_y + delta).min(max_y);
            }
            layout.origin.y = bounds.origin.y - scroll_y;
        }

        let mut selection_rects = Vec::new();
        if !self.placeholder && !self.selection.is_empty() {
            selection_rects = compute_selection_rects(&layout, &self.selection);
        }

        let caret_rect = if self.focused && !self.disabled && self.selection.is_empty() {
            let caret_byte = if self.placeholder { 0 } else { self.caret };
            let pos = layout.point_for_byte(caret_byte);
            Some(Bounds::new(pos, size(px(1.5), self.line_height)))
        } else {
            None
        };

        *self.layout_slot.borrow_mut() = Some(layout.clone());
        PrepaintState {
            layout,
            selection_rects,
            caret_rect,
        }
    }

    fn paint(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        bounds: Bounds<Pixels>,
        _: &mut Self::RequestLayoutState,
        prepaint: &mut Self::PrepaintState,
        window: &mut Window,
        cx: &mut App,
    ) {
        register_input_handler(
            self.disabled,
            &self.focus,
            bounds,
            self.entity.clone(),
            window,
            cx,
        );
        let new_sx = bounds.origin.x - prepaint.layout.origin.x;
        let new_sy = bounds.origin.y - prepaint.layout.origin.y;
        if new_sx != self.scroll_x || new_sy != self.scroll_y {
            let entity = self.entity.clone();
            window.defer(cx, move |_, cx| {
                entity.update(cx, |field, _| {
                    field.scroll_x = new_sx;
                    field.scroll_y = new_sy;
                });
            });
        }

        window.with_content_mask(Some(ContentMask { bounds }), |window| {
            for rect in &prepaint.selection_rects {
                window.paint_quad(fill(*rect, self.selection_color));
            }
            if let Some(lines) = &prepaint.layout.wrapped {
                let mut y = px(0.0);
                for line in lines.iter() {
                    let origin = point(prepaint.layout.origin.x, prepaint.layout.origin.y + y);
                    let _ = line.paint(origin, self.line_height, TextAlign::Left, None, window, cx);
                    y += self.line_height * (line.wrap_boundaries.len() + 1) as f32;
                }
            }
            if let Some(caret) = prepaint.caret_rect {
                window.paint_quad(fill(caret, self.caret_color));
            }
        });
    }
}

fn build_runs(
    line_len: usize,
    line_start: usize,
    font: &Font,
    color: Hsla,
    marked: Option<&Range<usize>>,
) -> Vec<TextRun> {
    if line_len == 0 {
        return Vec::new();
    }
    let line_end = line_start + line_len;
    let base = |len: usize, underline: bool| TextRun {
        len,
        font: font.clone(),
        color,
        background_color: None,
        underline: underline.then_some(UnderlineStyle {
            thickness: px(1.0),
            color: Some(color),
            wavy: false,
        }),
        strikethrough: None,
    };
    let Some(m) = marked else {
        return vec![base(line_len, false)];
    };
    let ov_start = m.start.max(line_start);
    let ov_end = m.end.min(line_end);
    if ov_start >= ov_end {
        return vec![base(line_len, false)];
    }
    let mut runs = Vec::with_capacity(3);
    if ov_start > line_start {
        runs.push(base(ov_start - line_start, false));
    }
    runs.push(base(ov_end - ov_start, true));
    if ov_end < line_end {
        runs.push(base(line_end - ov_end, false));
    }
    runs
}

fn compute_selection_rects(layout: &FieldLayout, selection: &Range<usize>) -> Vec<Bounds<Pixels>> {
    let mut rects = Vec::new();
    let Some(lines) = &layout.wrapped else {
        return rects;
    };
    let mut y = px(0.0);
    for (i, line) in lines.iter().enumerate() {
        let start = layout.line_byte_starts[i];
        let len = line.len();
        let end = start + len;
        let rows = line.wrap_boundaries.len() + 1;
        if selection.end > start && selection.start <= end {
            let local_start = selection.start.saturating_sub(start).min(len);
            let local_end = selection.end.saturating_sub(start).min(len);
            let p1 = line
                .position_for_index(local_start, layout.line_height)
                .unwrap_or(point(px(0.0), px(0.0)));
            let p2 = line
                .position_for_index(local_end, layout.line_height)
                .unwrap_or(p1);
            if (p1.y - p2.y).abs() < px(1.0) {
                let trailing = if selection.end > end {
                    px(4.0)
                } else {
                    px(0.0)
                };
                rects.push(Bounds::new(
                    point(layout.origin.x + p1.x, layout.origin.y + y + p1.y),
                    size((p2.x - p1.x).max(px(0.0)) + trailing, layout.line_height),
                ));
            } else {
                let first_right =
                    layout.viewport.size.width + (layout.viewport.origin.x - layout.origin.x);
                rects.push(Bounds::new(
                    point(layout.origin.x + p1.x, layout.origin.y + y + p1.y),
                    size((first_right - p1.x).max(px(0.0)), layout.line_height),
                ));
                let mut mid_y = p1.y + layout.line_height;
                while mid_y < p2.y - px(0.5) {
                    rects.push(Bounds::new(
                        point(layout.origin.x, layout.origin.y + y + mid_y),
                        size(first_right, layout.line_height),
                    ));
                    mid_y += layout.line_height;
                }
                rects.push(Bounds::new(
                    point(layout.origin.x, layout.origin.y + y + p2.y),
                    size(p2.x.max(px(0.0)), layout.line_height),
                ));
            }
        }
        y += layout.line_height * rows as f32;
    }
    rects
}
