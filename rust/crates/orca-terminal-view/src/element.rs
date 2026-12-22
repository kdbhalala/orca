//! GPUI `TerminalElement` painting directly from `alacritty_terminal::Term`.
//! Follows Zed's `terminal_view` architecture: single lock pass into merged background
//! rects and batched glyph runs, then lock-free shaping and GPU painting, plus inline images.

use std::sync::{Arc, Mutex};
use std::time::Instant;

use alacritty_terminal::index::Side;
use alacritty_terminal::sync::FairMutex;
use alacritty_terminal::term::Term;
use alacritty_terminal::vte::ansi::CursorShape;
use gpui::{
    App, BorderStyle, Bounds, Corners, CursorStyle, Edges, Element, ElementId, Font, FontFeatures,
    FontStyle, FontWeight, GlobalElementId, Hitbox, Hsla, InspectorElementId, LayoutId, Pixels,
    Point as GpuiPoint, RenderImage, TextAlign, TextRun, UnderlineStyle, Window, fill, font, point,
    px, quad, relative, size,
};

use crate::colors::TerminalPalette;
use crate::layout::{BatchedTextRun, CursorLayout, LayoutRect, layout_term};
use crate::links::HoveredLink;
use crate::search::SearchHighlights;
use crate::session::{ImageState, TermEventProxy, TerminalSession};

const DEFAULT_LINE_HEIGHT_MULTIPLIER: f32 = 1.25;
const DEFAULT_FONT_SIZE_PX: f32 = 13.0;
const PADDING_X_PX: f32 = 10.0;
const PADDING_Y_PX: f32 = 6.0;
const IDLE_SWEEP_INTERVAL_SECS: u64 = 5;

#[derive(Clone, Debug)]
pub struct TerminalElementStyle {
    pub font_family: String,
    pub font_size: Pixels,
    pub line_height_multiplier: f32,
    pub palette: TerminalPalette,
    pub padding_x: Pixels,
    pub padding_y: Pixels,
}

impl TerminalElementStyle {
    #[must_use]
    pub fn new(palette: TerminalPalette) -> Self {
        Self {
            font_family: default_mono_font_family().to_owned(),
            font_size: px(DEFAULT_FONT_SIZE_PX),
            line_height_multiplier: DEFAULT_LINE_HEIGHT_MULTIPLIER,
            palette,
            padding_x: px(PADDING_X_PX),
            padding_y: px(PADDING_Y_PX),
        }
    }
}

#[must_use]
pub const fn default_mono_font_family() -> &'static str {
    #[cfg(target_os = "macos")]
    {
        "Menlo"
    }
    #[cfg(target_os = "windows")]
    {
        "Consolas"
    }
    #[cfg(not(any(target_os = "macos", target_os = "windows")))]
    {
        "DejaVu Sans Mono"
    }
}

/// Measured cell metrics and content bounds for the terminal viewport.
#[derive(Clone, Copy, Debug)]
pub struct TerminalBounds {
    pub origin: GpuiPoint<Pixels>,
    pub bounds: Bounds<Pixels>,
    pub cell_width: Pixels,
    pub line_height: Pixels,
    pub cols: usize,
    pub rows: usize,
    pub scale_factor: f32,
}

impl TerminalBounds {
    #[must_use]
    pub fn measure(bounds: Bounds<Pixels>, style: &TerminalElementStyle, window: &Window) -> Self {
        let base_font = font(style.font_family.clone());
        let text_system = window.text_system();
        let font_id = text_system.resolve_font(&base_font);
        let measured_width = text_system
            .advance(font_id, style.font_size, 'm')
            .ok()
            .map(|adv| adv.width)
            .filter(|w| f32::from(*w) > 1.0)
            .unwrap_or_else(|| style.font_size * 0.6);

        // Keep exact unrounded cell advance so batched glyph runs match cell edges without drift/snap.
        let scale = window.scale_factor().max(1.0);
        let raw_line_height = f32::from(style.font_size) * style.line_height_multiplier;
        let line_height = px((raw_line_height * scale).ceil() / scale);
        let cell_width = measured_width.max(px(1.0));

        let origin_x = snap_px(f32::from(bounds.origin.x + style.padding_x), scale);
        let origin_y = snap_px(f32::from(bounds.origin.y + style.padding_y), scale);
        let inner_w = (f32::from(bounds.size.width) - f32::from(style.padding_x) * 2.0).max(0.0);
        let inner_h = (f32::from(bounds.size.height) - f32::from(style.padding_y) * 2.0).max(0.0);
        let cols = (inner_w / f32::from(cell_width)).floor().max(2.0) as usize;
        let rows = (inner_h / f32::from(line_height)).floor().max(1.0) as usize;

        Self {
            origin: point(px(origin_x), px(origin_y)),
            bounds,
            cell_width,
            line_height,
            cols,
            rows,
            scale_factor: scale,
        }
    }

    /// Exact device-pixel-aligned rectangle covering `[col, col + cell_count)` on `line`.
    /// Adjacent cells share the exact same boundary so highlights never drift or bleed.
    #[must_use]
    pub fn cell_rect(&self, line: i32, col: i32, cell_count: usize) -> Bounds<Pixels> {
        let ox = f32::from(self.origin.x);
        let oy = f32::from(self.origin.y);
        let cw = f32::from(self.cell_width);
        let lh = f32::from(self.line_height);
        let x0 = snap_px(ox + cw * col as f32, self.scale_factor);
        let x1 = snap_px(
            ox + cw * (col + cell_count as i32) as f32,
            self.scale_factor,
        );
        let y0 = snap_px(oy + lh * line as f32, self.scale_factor);
        let y1 = snap_px(oy + lh * (line + 1) as f32, self.scale_factor);
        Bounds::new(
            point(px(x0), px(y0)),
            size(px((x1 - x0).max(0.0)), px((y1 - y0).max(0.0))),
        )
    }

    /// Converts a window pixel position into viewport `(row, col, Side)`.
    #[must_use]
    pub fn position_to_cell(&self, pos: GpuiPoint<Pixels>) -> (usize, usize, Side) {
        let rel_x = f32::from(pos.x - self.origin.x).max(0.0);
        let rel_y = f32::from(pos.y - self.origin.y).max(0.0);
        let cw = f32::from(self.cell_width).max(1.0);
        let lh = f32::from(self.line_height).max(1.0);
        let raw_col = rel_x / cw;
        let col = (raw_col.floor() as usize).min(self.cols.saturating_sub(1));
        let row = ((rel_y / lh).floor() as usize).min(self.rows.saturating_sub(1));
        let side = if raw_col.fract() < 0.5 {
            Side::Left
        } else {
            Side::Right
        };
        (row, col, side)
    }
}

fn snap_px(value: f32, scale: f32) -> f32 {
    let s = scale.max(1.0);
    (value * s).round() / s
}

struct ImagePaintItem {
    image: Arc<RenderImage>,
    bounds: Bounds<Pixels>,
}

pub struct TerminalLayoutState {
    hitbox: Hitbox,
    bounds: TerminalBounds,
    background: Hsla,
    foreground: Hsla,
    link_color: Hsla,
    font_family: String,
    font_size: Pixels,
    rects: Vec<LayoutRect>,
    link_underlines: Vec<LayoutRect>,
    runs: Vec<BatchedTextRun>,
    images: Vec<ImagePaintItem>,
    dropped_images: Vec<Arc<RenderImage>>,
    cursor: Option<CursorLayout>,
    focused: bool,
    has_hovered_link: bool,
    preedit: Option<String>,
}

type BoundsCallback = Box<dyn FnOnce(TerminalBounds, &mut Window, &mut App)>;
type InputCallback = Box<dyn FnOnce(Bounds<Pixels>, &mut Window, &mut App)>;

pub struct TerminalElement {
    id: ElementId,
    term: Arc<FairMutex<Term<TermEventProxy>>>,
    image_state: Option<Arc<Mutex<ImageState>>>,
    style: TerminalElementStyle,
    focused: bool,
    show_cursor: bool,
    search_highlights: Option<SearchHighlights>,
    hovered_link: Option<HoveredLink>,
    preedit: Option<String>,
    on_bounds: Option<BoundsCallback>,
    on_paint_input: Option<InputCallback>,
    on_painted: Option<Box<dyn FnOnce(Instant)>>,
}

impl TerminalElement {
    #[must_use]
    pub fn new(
        id: impl Into<ElementId>,
        session: &TerminalSession,
        style: TerminalElementStyle,
        focused: bool,
    ) -> Self {
        Self {
            id: id.into(),
            term: session.term(),
            image_state: Some(session.image_state()),
            style,
            focused,
            show_cursor: true,
            search_highlights: None,
            hovered_link: None,
            preedit: None,
            on_bounds: None,
            on_paint_input: None,
            on_painted: None,
        }
    }

    #[must_use]
    pub const fn show_cursor(mut self, show: bool) -> Self {
        self.show_cursor = show;
        self
    }

    #[must_use]
    pub fn search_highlights(mut self, highlights: Option<SearchHighlights>) -> Self {
        self.search_highlights = highlights;
        self
    }

    #[must_use]
    pub fn hovered_link(mut self, link: Option<HoveredLink>) -> Self {
        self.hovered_link = link;
        self
    }

    #[must_use]
    pub fn preedit(mut self, text: Option<String>) -> Self {
        self.preedit = text;
        self
    }

    #[must_use]
    pub fn on_bounds(
        mut self,
        f: impl FnOnce(TerminalBounds, &mut Window, &mut App) + 'static,
    ) -> Self {
        self.on_bounds = Some(Box::new(f));
        self
    }

    #[must_use]
    pub fn on_paint_input(
        mut self,
        f: impl FnOnce(Bounds<Pixels>, &mut Window, &mut App) + 'static,
    ) -> Self {
        self.on_paint_input = Some(Box::new(f));
        self
    }

    #[must_use]
    pub fn on_painted(mut self, f: impl FnOnce(Instant) + 'static) -> Self {
        self.on_painted = Some(Box::new(f));
        self
    }
}

impl Element for TerminalElement {
    type RequestLayoutState = ();
    type PrepaintState = TerminalLayoutState;

    fn id(&self) -> Option<ElementId> {
        Some(self.id.clone())
    }

    fn source_location(&self) -> Option<&'static core::panic::Location<'static>> {
        None
    }

    fn request_layout(
        &mut self,
        _global_id: Option<&GlobalElementId>,
        _inspector_id: Option<&InspectorElementId>,
        window: &mut Window,
        cx: &mut App,
    ) -> (LayoutId, Self::RequestLayoutState) {
        let mut style = gpui::Style::default();
        style.size.width = relative(1.0).into();
        style.size.height = relative(1.0).into();
        (window.request_layout(style, None, cx), ())
    }

    fn prepaint(
        &mut self,
        _global_id: Option<&GlobalElementId>,
        _inspector_id: Option<&InspectorElementId>,
        bounds: Bounds<Pixels>,
        _request_layout: &mut Self::RequestLayoutState,
        window: &mut Window,
        cx: &mut App,
    ) -> Self::PrepaintState {
        let hitbox = window.insert_hitbox(bounds, gpui::HitboxBehavior::Normal);
        let measured = TerminalBounds::measure(bounds, &self.style, window);
        if let Some(cb) = self.on_bounds.take() {
            cb(measured, window, cx);
        }

        let laid_out = layout_term(
            &self.term,
            &self.style,
            self.focused,
            self.show_cursor,
            self.search_highlights.as_ref(),
            self.hovered_link.as_ref(),
        );

        let (images, dropped_images) = self
            .image_state
            .as_ref()
            .map(|st| {
                collect_inline_images(st, measured, laid_out.display_offset, laid_out.screen_lines)
            })
            .unwrap_or_default();

        TerminalLayoutState {
            hitbox,
            bounds: measured,
            background: self.style.palette.background,
            foreground: self.style.palette.foreground,
            link_color: self.style.palette.link,
            font_family: self.style.font_family.clone(),
            font_size: self.style.font_size,
            rects: laid_out.rects,
            link_underlines: laid_out.link_underlines,
            runs: laid_out.runs,
            images,
            dropped_images,
            cursor: laid_out.cursor,
            focused: self.focused,
            has_hovered_link: self.hovered_link.is_some(),
            preedit: self.preedit.take(),
        }
    }

    fn paint(
        &mut self,
        _global_id: Option<&GlobalElementId>,
        _inspector_id: Option<&InspectorElementId>,
        bounds: Bounds<Pixels>,
        _request_layout: &mut Self::RequestLayoutState,
        state: &mut Self::PrepaintState,
        window: &mut Window,
        cx: &mut App,
    ) {
        if let Some(cb) = self.on_paint_input.take() {
            cb(bounds, window, cx);
        }
        // Release evicted/idle inline image GPU textures from GPUI's sprite atlas.
        for dead in state.dropped_images.drain(..) {
            let _ = window.drop_image(dead);
        }
        if state.has_hovered_link {
            window.set_cursor_style(CursorStyle::PointingHand, &state.hitbox);
        }
        let origin = state.bounds.origin;
        let cw = state.bounds.cell_width;
        let lh = state.bounds.line_height;

        // 1. Solid terminal background.
        window.paint_quad(fill(bounds, state.background));

        // 2. Merged background, search highlight & selection rects aligned edge-to-edge per cell.
        for rect in &state.rects {
            let cell_bounds = state.bounds.cell_rect(rect.line, rect.col, rect.cell_count);
            window.paint_quad(fill(cell_bounds, rect.color));
        }

        // 2b. Inline images (Kitty / iTerm2 / Sixel) clipped to terminal bounds.
        for img in &state.images {
            let _ = window.paint_image(
                bounds,
                img.bounds,
                Corners::default(),
                Arc::clone(&img.image),
                0,
                false,
            );
        }

        // 3. Filled block cursor goes beneath glyph so inverted cursor text stays crisp.
        if let Some(cursor) = state.cursor
            && state.focused
            && cursor.shape == CursorShape::Block
        {
            paint_cursor(cursor, true, state.bounds, window);
        }

        // 4. Batched glyph runs (wide chars use `None` force_width so they are never squished).
        for run in &state.runs {
            let pos = state.bounds.cell_rect(run.line, run.col, 1).origin;
            let force_width = if run.is_wide { None } else { Some(cw) };
            let shaped = window.text_system().shape_line(
                run.text.as_str().into(),
                run.font_size,
                std::slice::from_ref(&run.style),
                force_width,
            );
            let _ = shaped.paint(pos, lh, TextAlign::Left, None, window, cx);
        }

        // 4b. Full-cell hovered link underlines (avoids GPUI force_width clipping the last cell).
        for ul in &state.link_underlines {
            let rect = state.bounds.cell_rect(ul.line, ul.col, ul.cell_count);
            window.paint_quad(fill(
                Bounds::new(
                    point(rect.origin.x, rect.origin.y + rect.size.height - px(2.0)),
                    size(rect.size.width, px(1.0)),
                ),
                state.link_color,
            ));
        }

        // 5. Beam, underline, or unfocused hollow cursor renders above text.
        if let Some(cursor) = state.cursor
            && !(state.focused && cursor.shape == CursorShape::Block)
        {
            paint_cursor(cursor, state.focused, state.bounds, window);
        }

        // 6. Active IME preedit / dead-key composition overlay at cursor.
        if let (Some(text), Some(cursor)) = (state.preedit.as_deref(), state.cursor)
            && !text.is_empty()
        {
            let pos = point(
                origin.x + cw * cursor.col as f32,
                origin.y + lh * cursor.line as f32,
            );
            let run = TextRun {
                len: text.len(),
                font: Font {
                    family: state.font_family.clone().into(),
                    features: FontFeatures::default(),
                    fallbacks: None,
                    weight: FontWeight::NORMAL,
                    style: FontStyle::Normal,
                },
                color: state.foreground,
                background_color: None,
                underline: Some(UnderlineStyle {
                    thickness: px(1.5),
                    color: Some(state.foreground),
                    wavy: false,
                }),
                strikethrough: None,
            };
            let shaped = window.text_system().shape_line(
                text.into(),
                state.font_size,
                std::slice::from_ref(&run),
                None,
            );
            window.paint_quad(fill(
                Bounds::new(pos, size(shaped.width.max(cw), lh)),
                state.background,
            ));
            let _ = shaped.paint(pos, lh, TextAlign::Left, None, window, cx);
        }

        if let Some(cb) = self.on_painted.take() {
            cb(Instant::now());
        }
    }
}

fn collect_inline_images(
    state_lock: &Arc<Mutex<ImageState>>,
    bounds: TerminalBounds,
    display_offset: i32,
    screen_lines: i32,
) -> (Vec<ImagePaintItem>, Vec<Arc<RenderImage>>) {
    let Ok(mut state) = state_lock.lock() else {
        return (Vec::new(), Vec::new());
    };
    let now = Instant::now();
    if now
        .saturating_duration_since(state.last_idle_sweep)
        .as_secs()
        >= IDLE_SWEEP_INTERVAL_SECS
    {
        let _ = state.cache.evict_idle(now);
        state.last_idle_sweep = now;
    }

    let cw = f32::from(bounds.cell_width);
    let lh = f32::from(bounds.line_height);
    let max_w = f32::from(bounds.bounds.size.width).max(cw);
    let placements = state.placements.clone();
    let mut painted = Vec::new();
    let mut alive_ids = Vec::new();

    for p in placements {
        let Some((image, pw, ph)) = state.cache.get_touch(p.image_id, now) else {
            continue;
        };
        alive_ids.push(p.image_id);
        let display_line = p.anchor.line.0 + display_offset;
        let col = p.anchor.column.0 as i32;

        let natural_w = (pw as f32 / bounds.scale_factor.max(1.0)).max(1.0);
        let natural_h = (ph as f32 / bounds.scale_factor.max(1.0)).max(1.0);
        let (draw_w, draw_h) = match (p.cols, p.rows) {
            (Some(c), Some(r)) => (c as f32 * cw, r as f32 * lh),
            (Some(c), None) => {
                let w = c as f32 * cw;
                let h = if p.preserve_aspect {
                    w * (natural_h / natural_w)
                } else {
                    natural_h
                };
                (w, h)
            }
            (None, Some(r)) => {
                let h = r as f32 * lh;
                let w = if p.preserve_aspect {
                    h * (natural_w / natural_h)
                } else {
                    natural_w
                };
                (w, h)
            }
            (None, None) => {
                if natural_w > max_w {
                    (max_w, natural_h * (max_w / natural_w))
                } else {
                    (natural_w, natural_h)
                }
            }
        };

        let y = f32::from(bounds.origin.y) + display_line as f32 * lh;
        let x = f32::from(bounds.origin.x) + col as f32 * cw;
        let max_y = f32::from(bounds.origin.y) + screen_lines as f32 * lh;
        if y + draw_h < f32::from(bounds.bounds.origin.y) || y > max_y {
            continue;
        }
        painted.push(ImagePaintItem {
            image,
            bounds: Bounds::new(point(px(x), px(y)), size(px(draw_w), px(draw_h))),
        });
    }

    if alive_ids.len() < state.placements.len() {
        state.placements.retain(|p| alive_ids.contains(&p.image_id));
    }
    let dropped = state.cache.take_pending_drops();
    (painted, dropped)
}

fn paint_cursor(cursor: CursorLayout, focused: bool, bounds: TerminalBounds, window: &mut Window) {
    let cell_span = if cursor.is_wide { 2 } else { 1 };
    let rect = bounds.cell_rect(cursor.line, cursor.col as i32, cell_span);
    let effective_shape = if focused {
        cursor.shape
    } else {
        CursorShape::HollowBlock
    };

    match effective_shape {
        CursorShape::Block => {
            window.paint_quad(fill(rect, cursor.color));
        }
        CursorShape::HollowBlock => {
            window.paint_quad(quad(
                rect,
                Corners::default(),
                gpui::transparent_black(),
                Edges::all(px(1.0)),
                cursor.color,
                BorderStyle::Solid,
            ));
        }
        CursorShape::Beam => {
            window.paint_quad(fill(
                Bounds::new(rect.origin, size(px(2.0), rect.size.height)),
                cursor.color,
            ));
        }
        CursorShape::Underline => {
            let h = px(2.0);
            window.paint_quad(fill(
                Bounds::new(
                    point(rect.origin.x, rect.origin.y + rect.size.height - h),
                    size(rect.size.width, h),
                ),
                cursor.color,
            ));
        }
        CursorShape::Hidden => {}
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cell_rect_aligns_adjacent_cells_without_gap_or_overlap() {
        let b = TerminalBounds {
            origin: point(px(10.0), px(6.0)),
            bounds: Bounds::new(point(px(0.0), px(0.0)), size(px(400.0), px(200.0))),
            cell_width: px(7.826),
            line_height: px(16.5),
            cols: 48,
            rows: 11,
            scale_factor: 2.0,
        };
        let prefix = b.cell_rect(0, 0, 5); // "demo@"
        let hit = b.cell_rect(0, 5, 4); // "orca"
        let after = b.cell_rect(0, 9, 1); // " "
        assert_eq!(prefix.origin.x + prefix.size.width, hit.origin.x);
        assert_eq!(hit.origin.x + hit.size.width, after.origin.x);
        // Must align to half-pixel boundaries at 2x scale.
        assert_eq!((f32::from(hit.origin.x) * 2.0).fract(), 0.0);
        assert_eq!((f32::from(hit.size.width) * 2.0).fract(), 0.0);
    }

    #[test]
    fn position_to_cell_maps_coordinates_and_sides() {
        let b = TerminalBounds {
            origin: point(px(10.0), px(6.0)),
            bounds: Bounds::new(point(px(0.0), px(0.0)), size(px(300.0), px(200.0))),
            cell_width: px(8.0),
            line_height: px(16.0),
            cols: 35,
            rows: 11,
            scale_factor: 1.0,
        };
        assert_eq!(
            b.position_to_cell(point(px(11.0), px(7.0))),
            (0, 0, Side::Left)
        );
        assert_eq!(
            b.position_to_cell(point(px(16.0), px(7.0))),
            (0, 0, Side::Right)
        );
        assert_eq!(
            b.position_to_cell(point(px(27.0), px(23.0))),
            (1, 2, Side::Left)
        );
    }
}
