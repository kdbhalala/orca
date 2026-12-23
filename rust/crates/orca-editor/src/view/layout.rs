//! The document surface: shaping the visible lines, scrolling, painting and the mouse.

use super::tabs::{DocumentLayout, Tabs};
use super::*;
use orca_ui::text_field::FieldLayout;
use std::{rc::Rc, time::Duration};

const GUTTER: f32 = 52.;
const CARET: f32 = 2.;

/// What the last frame drew, for hit testing and the IME.
pub(super) struct View {
    /// First visible line and how far it is scrolled above the top edge.
    pub top: usize,
    scrolling: bool,
    has_thumb: bool,
    pub top_px: Pixels,
    pub scroll_x: Pixels,
    max_width: Pixels,
    pub area: Bounds<Pixels>,
    pub line_height: Pixels,
    /// Visible lines and the document byte where they start.
    pub layout: Option<(DocumentLayout, usize)>,
}

impl Default for View {
    fn default() -> Self {
        Self {
            top: 0,
            scrolling: false,
            has_thumb: false,
            top_px: px(0.),
            scroll_x: px(0.),
            max_width: px(0.),
            area: Bounds::default(),
            line_height: px(18.),
            layout: None,
        }
    }
}

/// A mouse selection in progress.
pub(super) struct Drag {
    /// 1 character, 2 word, 3 line.
    unit: usize,
    origin: Range<usize>,
    /// Carets that stay while the drag moves (Alt-click).
    others: Vec<(usize, usize)>,
    at: Point<Pixels>,
    autoscroll: Option<Task<()>>,
}

fn mono() -> &'static str {
    if cfg!(target_os = "macos") {
        "Menlo"
    } else if cfg!(windows) {
        "Consolas"
    } else {
        "DejaVu Sans Mono"
    }
}

/// A run of code in the monospace font, shared with the diff view.
pub fn text_run(len: usize, color: Hsla) -> TextRun {
    TextRun {
        len,
        font: font(mono()),
        color,
        background_color: None,
        underline: None,
        strikethrough: None,
    }
}

fn run(len: usize, color: Hsla, underline: bool) -> TextRun {
    TextRun {
        underline: underline.then_some(UnderlineStyle {
            thickness: px(1.),
            color: Some(color),
            wavy: false,
        }),
        ..text_run(len, color)
    }
}

impl Editor {
    fn colored_runs(&self, bytes: Range<usize>, theme: &OrcaTheme) -> Vec<TextRun> {
        if bytes.is_empty() {
            return Vec::new();
        }
        let palette = syntax::palette(theme);
        let mut style = self
            .syntax
            .as_ref()
            .map_or_else(|| vec![0; bytes.len()], |s| s.colors(bytes.clone()));
        if let (Some(marked), Some(b)) = (&self.marked, &self.buffer) {
            let rope = b.text();
            let at =
                |n: usize| rope.char_to_byte(rope.utf16_cu_to_char(n.min(rope.len_utf16_cu())));
            let from = at(marked.start).clamp(bytes.start, bytes.end) - bytes.start;
            let to = at(marked.end).clamp(bytes.start, bytes.end) - bytes.start;
            style[from..to.max(from)]
                .iter_mut()
                .for_each(|s| *s |= 0x80);
        }
        let Some(b) = &self.buffer else {
            return Vec::new();
        };
        let mut runs = Vec::new();
        let mut start = 0;
        for end in 1..=style.len() {
            // A run may only end on a character boundary.
            let boundary = end == style.len()
                || (style[end] != style[start] && {
                    let at = bytes.start + end;
                    b.text().char_to_byte(b.text().byte_to_char(at)) == at
                });
            if boundary {
                let s = style[start];
                let color = palette[usize::from(s & 0x7f)];
                runs.push(run(end - start, color, s & 0x80 != 0));
                start = end;
            }
        }
        runs
    }

    /// Shapes lines from `first` until `enough(lines, visual rows)` or the end of the file.
    pub(super) fn shape(
        &self,
        first: usize,
        enough: impl Fn(usize, usize) -> bool,
        window: &mut Window,
        cx: &App,
    ) -> Option<(DocumentLayout, usize)> {
        let b = self.buffer.as_ref()?;
        let theme = OrcaTheme::from_app(cx);
        let rope = b.text();
        let size = px(theme.styleguide.subtext_font_px);
        let width = self.wrap.then(|| self.view.area.size.width.max(px(16.)));
        let base = rope.line_to_byte(first);
        let mut tabs = Tabs::default();
        let (mut lines, mut starts, mut rows) = (Vec::new(), Vec::new(), 0);
        for row in first..rope.len_lines() {
            if enough(lines.len(), rows) {
                break;
            }
            let start = rope.line_to_byte(row);
            let (lo, hi) = b.line_bounds(row);
            let text = rope.slice(lo..hi.min(lo + 10_000)).to_string();
            let mut runs = self.colored_runs(start..start + text.len(), &theme);
            let text = tabs.expand(start - base, text, self.indent().width, &mut runs);
            let line = window
                .text_system()
                .shape_text(text.into(), size, &runs, width, None)
                .ok()?
                .into_iter()
                .next()?;
            rows += line.wrap_boundaries.len() + 1;
            lines.push(line);
            starts.push(tabs.display(start - base));
        }
        let layout = FieldLayout {
            viewport: self.view.area,
            origin: self.view.area.origin,
            line_height: self.view.line_height,
            content_height: self.view.line_height * rows as f32,
            wrapped: Some(Rc::new(lines)),
            line_byte_starts: starts,
            multiline: true,
        };
        Some((
            DocumentLayout {
                field: layout,
                tabs,
            },
            base,
        ))
    }

    fn line_height_of(&self, line: usize, window: &mut Window, cx: &App) -> Pixels {
        if !self.wrap {
            return self.view.line_height;
        }
        self.shape(line, |n, _| n == 1, window, cx)
            .map_or(self.view.line_height, |(l, _)| l.content_height)
    }

    /// Makes `top`/`top_px` name a visible line, without scrolling past either end.
    fn settle(&mut self, window: &mut Window, cx: &App) {
        let Some(b) = &self.buffer else { return };
        let last = b.text().len_lines() - 1;
        let height = self.view.area.size.height;
        self.view.top = self.view.top.min(last);
        let mut h = self.line_height_of(self.view.top, window, cx);
        while self.view.top_px >= h && self.view.top < last {
            self.view.top_px -= h;
            self.view.top += 1;
            h = self.line_height_of(self.view.top, window, cx);
        }
        self.scroll_up_into(window, cx);
        let mut below = -self.view.top_px;
        let mut line = self.view.top;
        while line <= last && below < height {
            below += self.line_height_of(line, window, cx);
            line += 1;
        }
        if below < height {
            self.view.top_px -= height - below;
            self.scroll_up_into(window, cx);
        }
    }

    fn scroll_up_into(&mut self, window: &mut Window, cx: &App) {
        while self.view.top_px < px(0.) && self.view.top > 0 {
            self.view.top -= 1;
            self.view.top_px += self.line_height_of(self.view.top, window, cx);
        }
        self.view.top_px = self.view.top_px.max(px(0.));
    }

    /// Scrolls vertically so the row holding char `pos` is on screen.
    fn reveal_row(&mut self, pos: usize, center: bool, window: &mut Window, cx: &App) {
        let Some(b) = &self.buffer else { return };
        let rope = b.text();
        let pos = pos.min(rope.len_chars());
        let line = rope.char_to_line(pos);
        let byte = rope.char_to_byte(pos);
        let Some((one, base)) = self.shape(line, |n, _| n == 1, window, cx) else {
            return;
        };
        let row = one.point_for_byte(byte - base).y - one.origin.y;
        let (height, lh) = (self.view.area.size.height, self.view.line_height);
        let above = line < self.view.top || (line == self.view.top && row < self.view.top_px);
        let near = !above && (line - self.view.top) as f32 <= height / lh + 1.;
        let y = near.then(|| {
            (self.view.top..line).fold(row - self.view.top_px, |y, l| {
                y + self.line_height_of(l, window, cx)
            })
        });
        if y.is_some_and(|y| y + lh <= height) {
            return;
        }
        let offset = if center {
            (height - lh) / 2.
        } else if above {
            px(0.)
        } else {
            height - lh
        };
        self.view.top = line;
        self.view.top_px = row - offset;
        self.settle(window, cx);
    }

    /// Lays out one frame.
    fn prepare(&mut self, bounds: Bounds<Pixels>, window: &mut Window, cx: &App) -> Frame {
        let theme = OrcaTheme::from_app(cx);
        let size = px(theme.styleguide.subtext_font_px);
        let lh = (size * 1.5).round();
        self.view.line_height = lh;
        self.view.area = Bounds::from_corners(
            point(bounds.left() + px(GUTTER), bounds.top()),
            bounds.bottom_right(),
        );
        let mut frame = Frame {
            line_height: lh,
            ..Frame::default()
        };
        let reveal = self.reveal.take();
        if let Some((pos, center)) = reveal {
            self.reveal_row(pos, center, window, cx);
        }
        self.settle(window, cx);
        let (top_px, height) = (self.view.top_px, self.view.area.size.height);
        let enough = |_, rows| lh * rows as f32 - top_px >= height;
        let Some((mut layout, base)) = self.shape(self.view.top, enough, window, cx) else {
            return frame;
        };
        let Some(b) = &self.buffer else { return frame };
        let rope = b.text();
        let lines = layout.wrapped.clone().unwrap_or_default();
        self.view.max_width = lines
            .iter()
            .map(|l| l.unwrapped_layout.width)
            .fold(px(0.), Pixels::max);
        if self.wrap {
            self.view.scroll_x = px(0.);
        }
        let area = self.view.area;
        layout.origin = point(area.left() - self.view.scroll_x, area.top() - top_px);
        let end = base
            + layout
                .line_byte_starts
                .last()
                .zip(lines.last())
                .map_or(0, |(start, line)| layout.tabs.source(start + line.len()));
        if let Some((pos, _)) = reveal
            && !self.wrap
        {
            let byte = rope.char_to_byte(pos.min(rope.len_chars()));
            if (base..=end).contains(&byte) {
                let x = layout.point_for_byte(byte - base).x - layout.origin.x;
                let pad = px(CARET + 24.);
                if x < self.view.scroll_x {
                    self.view.scroll_x = (x - pad).max(px(0.));
                } else if x > self.view.scroll_x + area.size.width - px(CARET) {
                    self.view.scroll_x = x - area.size.width + pad;
                }
                layout.origin.x = area.left() - self.view.scroll_x;
            }
        }
        // A newline shows as half a character, as in Monaco.
        let newline = size * 0.3;
        let visible = |r: Range<usize>| {
            (r.end > base && r.start <= end)
                .then(|| layout.range(r.start.max(base) - base..r.end.min(end + 2) - base))
        };
        let mut y = layout.origin.y;
        for (i, line) in lines.iter().enumerate() {
            let height = lh * (line.wrap_boundaries.len() + 1) as f32;
            if let Some(color) = self.conflict_color(rope.line_to_byte(self.view.top + i), &theme) {
                let at = point(area.left(), y);
                let size = gpui::size(area.size.width, height);
                frame.quads.push((Bounds::new(at, size), color));
            }
            y += height;
        }
        for (a, h) in b.cursors() {
            let at = rope.char_to_byte(h);
            if a == h && (base..=end).contains(&at) {
                let y = layout.point_for_byte(at - base).y;
                frame.quads.push((
                    Bounds::new(point(area.left(), y), gpui::size(area.size.width, lh)),
                    theme.muted_foreground().opacity(0.08),
                ));
            }
        }
        let first = self.matches.partition_point(|m| m.end <= base);
        for m in self.matches[first..].iter().take_while(|m| m.start <= end) {
            if let Some(r) = visible(m.clone()) {
                for rect in layout.selection_rects(&r, px(0.)) {
                    frame.quads.push((rect, theme.accent()));
                }
            }
        }
        for (anchor, head) in b.cursors() {
            let byte = |c| rope.char_to_byte(c);
            if let Some(r) = visible(byte(anchor.min(head))..byte(anchor.max(head))) {
                for rect in layout.selection_rects(&r, newline) {
                    frame.quads.push((rect, theme.selection_bg()));
                }
            }
            let head = byte(head);
            if (base..=end).contains(&head) {
                let at = layout.point_for_byte(head - base);
                frame
                    .carets
                    .push(Bounds::new(at, gpui::size(px(CARET), lh)));
            }
        }
        frame.caret_color = theme.foreground();
        let mut y = layout.origin.y;
        for (i, line) in lines.iter().enumerate() {
            let number = (self.view.top + i + 1).to_string();
            let runs = [run(number.len(), theme.muted_foreground(), false)];
            let shaped = window
                .text_system()
                .shape_line(number.into(), size, &runs, None);
            let at = point(area.left() - px(12.) - shaped.width, y);
            frame.numbers.push((at, shaped));
            y += lh * (line.wrap_boundaries.len() + 1) as f32;
        }
        let total = rope.len_lines();
        self.view.has_thumb = total > lines.len();
        if self.view.has_thumb {
            let thumb = height * (lines.len() as f32 / total as f32).max(0.08);
            let offset =
                (height - thumb) * (self.view.top as f32 / (total - lines.len()) as f32).min(1.);
            frame.quads.push((
                Bounds::new(
                    point(area.right() - px(8.), area.top() + offset),
                    gpui::size(px(6.), thumb),
                ),
                theme.muted_foreground().opacity(0.45),
            ));
        }
        frame.layout = Some(layout.field.clone());
        self.view.layout = Some((layout, base));
        frame
    }

    /// The char under `position`, from what the last frame drew.
    pub(super) fn char_at(&self, position: Point<Pixels>) -> Option<usize> {
        let (layout, base) = self.view.layout.as_ref()?;
        let rope = self.buffer.as_ref()?.text();
        let byte = (base + layout.byte_index_for_point(position)).min(rope.len_bytes());
        Some(rope.byte_to_char(byte))
    }

    /// The word or line a double or triple click covers at `pos`.
    fn unit_at(&self, unit: usize, pos: usize) -> Range<usize> {
        let Some(b) = &self.buffer else {
            return pos..pos;
        };
        match unit {
            2 => {
                let (start, end) = b.line_bounds_at(pos);
                if start == end {
                    pos..pos
                } else {
                    b.word_range_at(if pos == end { pos - 1 } else { pos })
                }
            }
            3 => {
                let rope = b.text();
                let line = rope.char_to_line(pos);
                let next = (line + 1).min(rope.len_lines());
                rope.line_to_char(line)..rope.line_to_char(next)
            }
            _ => pos..pos,
        }
    }

    fn scroll_track(&mut self, y: Pixels, cx: &mut Context<Self>) {
        let area = self.view.area;
        if let Some(b) = &self.buffer {
            let rows = (area.size.height / self.view.line_height) as usize;
            let total = b.text().len_lines();
            let ratio = ((y - area.top()) / area.size.height).clamp(0., 1.);
            self.view.top = ((ratio * total as f32) as usize)
                .saturating_sub(rows / 2)
                .min(total.saturating_sub(rows));
            self.view.top_px = px(0.);
            self.reveal = None;
            cx.notify();
        }
    }
    pub fn viewport(&self) -> (Bounds<Pixels>, usize) {
        (self.view.area, self.view.top)
    }
    fn end_drag(&mut self) {
        self.view.scrolling = false;
        self.drag = None;
    }

    fn mouse_down(&mut self, e: &MouseDownEvent, w: &mut Window, cx: &mut Context<Self>) {
        w.focus(&self.focus, cx);
        self.end_drag();
        self.view.scrolling =
            self.view.has_thumb && e.position.x >= self.view.area.right() - px(10.);
        if self.view.scrolling {
            self.scroll_track(e.position.y, cx);
            return;
        }
        let Some(pos) = self.char_at(e.position) else {
            return;
        };
        let unit = e.click_count.clamp(1, 3);
        let origin = self.unit_at(unit, pos);
        let Some(b) = &mut self.buffer else { return };
        let mut others = if e.modifiers.alt {
            b.cursors()
        } else {
            Vec::new()
        };
        let (anchor, head) = if e.modifiers.shift {
            others.clear();
            (b.cursors()[0].0, pos)
        } else {
            (origin.start, origin.end)
        };
        let mut all = others.clone();
        all.push((anchor, head));
        b.select_cursors(all);
        self.drag = Some(Drag {
            unit,
            origin: if e.modifiers.shift {
                anchor..anchor
            } else {
                origin
            },
            others,
            at: e.position,
            autoscroll: None,
        });
        self.goal.clear();
        cx.notify();
    }

    fn drag_to(&mut self, position: Point<Pixels>, cx: &mut Context<Self>) {
        let Some(pos) = self.char_at(position) else {
            return;
        };
        let Some(drag) = &self.drag else { return };
        let (unit, origin, others) = (drag.unit, drag.origin.clone(), drag.others.clone());
        let cursor = if pos < origin.start {
            (origin.end, self.unit_at(unit, pos).start)
        } else {
            let end = self.unit_at(unit, pos).end;
            (origin.start, end.max(origin.end))
        };
        let Some(b) = &mut self.buffer else { return };
        let mut all = others;
        all.push(cursor);
        b.select_cursors(all);
        if let Some(drag) = &mut self.drag {
            drag.at = position;
        }
        cx.notify();
    }

    fn drag_move(&mut self, e: &MouseMoveEvent, cx: &mut Context<Self>) {
        if e.pressed_button != Some(MouseButton::Left) {
            self.end_drag();
            return;
        }
        if self.view.scrolling {
            self.scroll_track(e.position.y, cx);
            return;
        }
        self.drag_to(e.position, cx);
        let area = self.view.area;
        let outside = e.position.y < area.top() || e.position.y > area.bottom();
        let side = !self.wrap && (e.position.x < area.left() || e.position.x > area.right());
        let Some(drag) = &mut self.drag else { return };
        if !(outside || side) {
            drag.autoscroll = None;
        } else if drag.autoscroll.is_none() {
            // The pointer may rest outside the editor, so scrolling needs its own clock.
            drag.autoscroll = Some(cx.spawn(async move |this, cx| {
                loop {
                    cx.background_executor()
                        .timer(Duration::from_millis(30))
                        .await;
                    if this.update(cx, |this, cx| this.autoscroll(cx)).is_err() {
                        break;
                    }
                }
            }));
        }
    }

    fn autoscroll(&mut self, cx: &mut Context<Self>) {
        let Some(at) = self.drag.as_ref().map(|d| d.at) else {
            return;
        };
        let (area, lh) = (self.view.area, self.view.line_height);
        if at.y < area.top() {
            self.view.top_px -= lh;
        } else if at.y > area.bottom() {
            self.view.top_px += lh;
        }
        if at.x < area.left() {
            self.scroll_sideways(-lh);
        } else if at.x > area.right() {
            self.scroll_sideways(lh);
        }
        self.drag_to(at, cx);
        cx.notify();
    }

    fn scroll_sideways(&mut self, by: Pixels) {
        let room = (self.view.max_width - self.view.area.size.width + px(24.)).max(px(0.));
        let limit = room.max(self.view.scroll_x);
        self.view.scroll_x = (self.view.scroll_x + by).clamp(px(0.), limit);
    }

    fn wheel(&mut self, e: &ScrollEvent, _: &mut Window, cx: &mut Context<Self>) {
        let delta = e.delta.pixel_delta(self.view.line_height);
        self.view.top_px -= delta.y;
        if !self.wrap {
            self.scroll_sideways(-delta.x);
        }
        cx.stop_propagation();
        cx.notify();
    }

    pub(super) fn surface(&self, cx: &mut Context<Self>) -> impl IntoElement {
        div()
            .flex()
            .flex_1()
            .min_h_0()
            .w_full()
            .overflow_hidden()
            .font_family(mono())
            .cursor_text()
            .on_mouse_down(MouseButton::Left, cx.listener(Self::mouse_down))
            // A click can end before the frame that starts watching the drag.
            .on_mouse_up(
                MouseButton::Left,
                cx.listener(|this, _, _, _| this.end_drag()),
            )
            .on_scroll(cx.listener(Self::wheel))
            .child(Surface(cx.entity()))
    }
}

#[derive(Default)]
pub(super) struct Frame {
    layout: Option<FieldLayout>,
    quads: Vec<(Bounds<Pixels>, Hsla)>,
    carets: Vec<Bounds<Pixels>>,
    caret_color: Hsla,
    numbers: Vec<(Point<Pixels>, ShapedLine)>,
    line_height: Pixels,
}

struct Surface(Entity<Editor>);

impl Element for Surface {
    type RequestLayoutState = ();
    type PrepaintState = Frame;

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
        style.size.height = relative(1.).into();
        (window.request_layout(style, [], cx), ())
    }

    fn prepaint(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        bounds: Bounds<Pixels>,
        (): &mut (),
        window: &mut Window,
        cx: &mut App,
    ) -> Frame {
        self.0
            .update(cx, |editor, cx| editor.prepare(bounds, window, cx))
    }

    fn paint(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        bounds: Bounds<Pixels>,
        (): &mut (),
        frame: &mut Frame,
        window: &mut Window,
        cx: &mut App,
    ) {
        let editor = self.0.read(cx);
        let (focus, area, dragging) = (
            editor.focus.clone(),
            editor.view.area,
            editor.drag.is_some() || editor.view.scrolling,
        );
        window.handle_input(&focus, ElementInputHandler::new(area, self.0.clone()), cx);
        if dragging {
            let this = self.0.clone();
            window.on_mouse_event(move |e: &MouseMoveEvent, phase, _, cx| {
                if phase == DispatchPhase::Capture {
                    this.update(cx, |this, cx| this.drag_move(e, cx));
                }
            });
            let this = self.0.clone();
            window.on_mouse_event(move |_: &MouseUpEvent, phase, _, cx| {
                if phase == DispatchPhase::Capture {
                    this.update(cx, |this, _| this.end_drag());
                }
            });
        }
        let lh = frame.line_height;
        window.with_content_mask(Some(ContentMask { bounds }), |window| {
            for (at, number) in &frame.numbers {
                let _ = number.paint(*at, lh, TextAlign::Left, None, window, cx);
            }
        });
        window.with_content_mask(Some(ContentMask { bounds: area }), |window| {
            for (rect, color) in &frame.quads {
                window.paint_quad(fill(*rect, *color));
            }
            if let Some(layout) = &frame.layout {
                let mut y = layout.origin.y;
                for line in layout.wrapped.iter().flat_map(|l| l.iter()) {
                    let at = point(layout.origin.x, y);
                    let _ = line.paint(at, lh, TextAlign::Left, None, window, cx);
                    y += lh * (line.wrap_boundaries.len() + 1) as f32;
                }
            }
            if focus.is_focused(window) {
                for caret in &frame.carets {
                    window.paint_quad(fill(*caret, frame.caret_color));
                }
            }
        });
    }
}
