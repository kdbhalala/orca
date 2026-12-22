//! GPUI `TerminalElement` painting directly from `alacritty_terminal::Term`.
//! Follows Zed's `terminal_view` architecture: single lock pass into merged background
//! rects and batched glyph runs, then lock-free shaping and GPU painting.

use std::mem;
use std::sync::Arc;
use std::time::Instant;

use alacritty_terminal::grid::Dimensions;
use alacritty_terminal::index::Side;
use alacritty_terminal::sync::FairMutex;
use alacritty_terminal::term::Term;
use alacritty_terminal::term::cell::Flags;
use alacritty_terminal::vte::ansi::{Color, CursorShape, NamedColor};
use gpui::{
    App, BorderStyle, Bounds, Corners, CursorStyle, Edges, Element, ElementId, Font, FontFeatures,
    FontStyle, FontWeight, GlobalElementId, Hitbox, Hsla, InspectorElementId, LayoutId, Pixels,
    Point as GpuiPoint, StrikethroughStyle, TextAlign, TextRun, UnderlineStyle, Window, fill, font,
    point, px, quad, relative, size,
};

use crate::colors::{TerminalPalette, dim_color};
use crate::links::HoveredLink;
use crate::search::{MatchHighlight, SearchHighlights};
use crate::session::{TermEventProxy, TerminalSession};

const DEFAULT_LINE_HEIGHT_MULTIPLIER: f32 = 1.25;
const DEFAULT_FONT_SIZE_PX: f32 = 13.0;
const PADDING_X_PX: f32 = 10.0;
const PADDING_Y_PX: f32 = 6.0;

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

        // Snap line height to device pixels to prevent row-height drift.
        let scale = window.scale_factor().max(1.0);
        let raw_line_height = f32::from(style.font_size) * style.line_height_multiplier;
        let line_height = px((raw_line_height * scale).ceil() / scale);
        let cell_width = px((f32::from(measured_width) * scale).round() / scale).max(px(1.0));

        let inner_w = (f32::from(bounds.size.width) - f32::from(style.padding_x) * 2.0).max(0.0);
        let inner_h = (f32::from(bounds.size.height) - f32::from(style.padding_y) * 2.0).max(0.0);
        let cols = (inner_w / f32::from(cell_width)).floor().max(2.0) as usize;
        let rows = (inner_h / f32::from(line_height)).floor().max(1.0) as usize;

        Self {
            origin: point(
                bounds.origin.x + style.padding_x,
                bounds.origin.y + style.padding_y,
            ),
            bounds,
            cell_width,
            line_height,
            cols,
            rows,
        }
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

#[derive(Clone, Debug)]
struct LayoutRect {
    line: i32,
    col: i32,
    cell_count: usize,
    color: Hsla,
}

#[derive(Debug)]
struct BatchedTextRun {
    line: i32,
    col: i32,
    cell_count: usize,
    is_wide: bool,
    text: String,
    style: TextRun,
    font_size: Pixels,
}

impl BatchedTextRun {
    fn can_append(&self, line: i32, col: i32, style: &TextRun, is_wide: bool) -> bool {
        !self.is_wide
            && !is_wide
            && self.line == line
            && self.col + self.cell_count as i32 == col
            && self.style.font == style.font
            && self.style.color == style.color
            && self.style.underline == style.underline
            && self.style.strikethrough == style.strikethrough
    }

    fn push_char(&mut self, c: char, counts_cell: bool) {
        self.text.push(c);
        self.style.len += c.len_utf8();
        if counts_cell {
            self.cell_count += 1;
        }
    }
}

#[derive(Clone, Copy, Debug)]
struct CursorLayout {
    line: i32,
    col: usize,
    shape: CursorShape,
    is_wide: bool,
    color: Hsla,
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

        let (rects, link_underlines, runs, cursor) = layout_term(
            &self.term,
            &self.style,
            self.focused,
            self.show_cursor,
            self.search_highlights.as_ref(),
            self.hovered_link.as_ref(),
        );

        TerminalLayoutState {
            hitbox,
            bounds: measured,
            background: self.style.palette.background,
            foreground: self.style.palette.foreground,
            link_color: self.style.palette.link,
            font_family: self.style.font_family.clone(),
            font_size: self.style.font_size,
            rects,
            link_underlines,
            runs,
            cursor,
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
        if state.has_hovered_link {
            window.set_cursor_style(CursorStyle::PointingHand, &state.hitbox);
        }
        let origin = state.bounds.origin;
        let cw = state.bounds.cell_width;
        let lh = state.bounds.line_height;

        // 1. Solid terminal background.
        window.paint_quad(fill(bounds, state.background));

        // 2. Merged background, search highlight & selection rects.
        for rect in &state.rects {
            let x = (origin.x + cw * rect.col as f32).floor();
            let y = origin.y + lh * rect.line as f32;
            let width = (cw * rect.cell_count as f32).ceil() + px(0.5);
            window.paint_quad(fill(Bounds::new(point(x, y), size(width, lh)), rect.color));
        }

        // 3. Filled block cursor goes beneath glyph so inverted cursor text stays crisp.
        if let Some(cursor) = state.cursor
            && state.focused
            && cursor.shape == CursorShape::Block
        {
            paint_cursor(cursor, true, origin, cw, lh, window);
        }

        // 4. Batched glyph runs (wide chars use `None` force_width so they are never squished).
        for run in &state.runs {
            let pos = point(
                origin.x + cw * run.col as f32,
                origin.y + lh * run.line as f32,
            );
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
            let x = origin.x + cw * ul.col as f32;
            let y = origin.y + lh * (ul.line + 1) as f32 - px(2.0);
            let width = cw * ul.cell_count as f32;
            window.paint_quad(fill(
                Bounds::new(point(x, y), size(width, px(1.0))),
                state.link_color,
            ));
        }

        // 5. Beam, underline, or unfocused hollow cursor renders above text.
        if let Some(cursor) = state.cursor
            && !(state.focused && cursor.shape == CursorShape::Block)
        {
            paint_cursor(cursor, state.focused, origin, cw, lh, window);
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

fn paint_cursor(
    cursor: CursorLayout,
    focused: bool,
    origin: GpuiPoint<Pixels>,
    cw: Pixels,
    lh: Pixels,
    window: &mut Window,
) {
    let x = origin.x + cw * cursor.col as f32;
    let y = origin.y + lh * cursor.line as f32;
    let width = if cursor.is_wide { cw * 2.0 } else { cw };
    let effective_shape = if focused {
        cursor.shape
    } else {
        CursorShape::HollowBlock
    };

    match effective_shape {
        CursorShape::Block => {
            window.paint_quad(fill(
                Bounds::new(point(x, y), size(width, lh)),
                cursor.color,
            ));
        }
        CursorShape::HollowBlock => {
            window.paint_quad(quad(
                Bounds::new(point(x, y), size(width, lh)),
                Corners::default(),
                gpui::transparent_black(),
                Edges::all(px(1.0)),
                cursor.color,
                BorderStyle::Solid,
            ));
        }
        CursorShape::Beam => {
            window.paint_quad(fill(
                Bounds::new(point(x, y), size(px(2.0), lh)),
                cursor.color,
            ));
        }
        CursorShape::Underline => {
            let h = px(2.0);
            window.paint_quad(fill(
                Bounds::new(point(x, y + lh - h), size(width, h)),
                cursor.color,
            ));
        }
        CursorShape::Hidden => {}
    }
}

fn layout_term(
    term: &Arc<FairMutex<Term<TermEventProxy>>>,
    style: &TerminalElementStyle,
    focused: bool,
    show_cursor: bool,
    search_highlights: Option<&SearchHighlights>,
    hovered_link: Option<&HoveredLink>,
) -> (
    Vec<LayoutRect>,
    Vec<LayoutRect>,
    Vec<BatchedTextRun>,
    Option<CursorLayout>,
) {
    let guard = term.lock();
    let content = guard.renderable_content();
    let display_offset = content.display_offset as i32;
    let cursor_state = content.cursor;
    let selection = content.selection;
    let screen_lines = guard.screen_lines() as i32;
    let palette = &style.palette;

    let display_cursor_line = cursor_state.point.line.0 + display_offset;
    let cursor_visible = show_cursor
        && cursor_state.shape != CursorShape::Hidden
        && display_cursor_line >= 0
        && display_cursor_line < screen_lines;

    let mut rects: Vec<LayoutRect> = Vec::with_capacity(64);
    let mut link_underlines: Vec<LayoutRect> = Vec::new();
    let mut runs: Vec<BatchedTextRun> = Vec::with_capacity(128);
    let mut current_run: Option<BatchedTextRun> = None;
    let mut cursor_is_wide = false;
    let mut search_cursor = search_highlights.map(SearchHighlights::cursor);
    let mut search_seeked = false;

    for indexed in content.display_iter {
        let pt = indexed.point;
        let cell = indexed.cell;
        let display_line = pt.line.0 + display_offset;
        if display_line < 0 || display_line >= screen_lines {
            continue;
        }
        let col = pt.column.0 as i32;
        let is_cursor_cell = pt == cursor_state.point;
        if is_cursor_cell && cell.flags.contains(Flags::WIDE_CHAR) {
            cursor_is_wide = true;
        }

        let is_selected = selection.is_some_and(|range| {
            range.contains_cell(&indexed, cursor_state.point, cursor_state.shape)
        });
        let match_hl = match search_cursor.as_mut() {
            Some(cur) => {
                if !search_seeked {
                    cur.seek_to(pt);
                    search_seeked = true;
                }
                cur.highlight_at(pt)
            }
            None => MatchHighlight::None,
        };
        let is_hovered_link = hovered_link.is_some_and(|l| l.contains(pt));
        if is_hovered_link {
            if let Some(last) = link_underlines.last_mut()
                && last.line == display_line
                && last.col + last.cell_count as i32 == col
            {
                last.cell_count += 1;
            } else {
                link_underlines.push(LayoutRect {
                    line: display_line,
                    col,
                    cell_count: 1,
                    color: palette.link,
                });
            }
        }

        let mut fg_color = cell.fg;
        let mut bg_color = cell.bg;
        if cell.flags.contains(Flags::INVERSE) {
            mem::swap(&mut fg_color, &mut bg_color);
        }

        // Background rect (selection > active search match > search match > cell bg).
        let bg_hsla = if is_selected {
            Some(palette.selection_bg)
        } else if match_hl == MatchHighlight::Active {
            Some(palette.search_match_active_bg)
        } else if match_hl == MatchHighlight::Match {
            Some(palette.search_match_bg)
        } else if !palette.is_default_bg(bg_color) {
            Some(palette.resolve(bg_color))
        } else {
            None
        };
        if let Some(color) = bg_hsla {
            if let Some(last) = rects.last_mut()
                && last.line == display_line
                && last.col + last.cell_count as i32 == col
                && last.color == color
            {
                last.cell_count += 1;
            } else {
                rects.push(LayoutRect {
                    line: display_line,
                    col,
                    cell_count: 1,
                    color,
                });
            }
        }

        if cell
            .flags
            .intersects(Flags::WIDE_CHAR_SPACER | Flags::LEADING_WIDE_CHAR_SPACER)
        {
            continue;
        }

        let ch = if cell.c == '\t' { ' ' } else { cell.c };
        let has_decoration = cell.flags.intersects(
            Flags::UNDERLINE
                | Flags::DOUBLE_UNDERLINE
                | Flags::UNDERCURL
                | Flags::DOTTED_UNDERLINE
                | Flags::DASHED_UNDERLINE
                | Flags::STRIKEOUT,
        );
        if ch == ' ' && cell.extra.is_none() && !has_decoration {
            continue;
        }

        let mut fg = if cell.flags.contains(Flags::HIDDEN) {
            palette.resolve(bg_color)
        } else if focused
            && cursor_visible
            && is_cursor_cell
            && cursor_state.shape == CursorShape::Block
        {
            palette.cursor_text
        } else if !is_selected && match_hl == MatchHighlight::Active {
            palette.search_match_active_fg
        } else if is_hovered_link && matches!(fg_color, Color::Named(NamedColor::Foreground)) {
            palette.link
        } else if is_selected && matches!(fg_color, Color::Named(NamedColor::Foreground)) {
            palette.foreground
        } else {
            palette.resolve(fg_color)
        };
        if cell.flags.contains(Flags::DIM) {
            fg = dim_color(fg);
        }

        let weight = if cell.flags.contains(Flags::BOLD) {
            FontWeight::BOLD
        } else {
            FontWeight::NORMAL
        };
        let font_style = if cell.flags.contains(Flags::ITALIC) {
            FontStyle::Italic
        } else {
            FontStyle::Normal
        };
        let underline = underline_style(cell.flags, fg);
        let strikethrough = cell
            .flags
            .contains(Flags::STRIKEOUT)
            .then_some(StrikethroughStyle {
                thickness: px(1.0),
                color: Some(fg),
            });

        let text_run = TextRun {
            len: ch.len_utf8(),
            font: Font {
                family: style.font_family.clone().into(),
                features: FontFeatures::default(),
                fallbacks: None,
                weight,
                style: font_style,
            },
            color: fg,
            background_color: None,
            underline,
            strikethrough,
        };
        let is_wide = cell.flags.contains(Flags::WIDE_CHAR);

        if let Some(batch) = current_run.as_mut()
            && batch.can_append(display_line, col, &text_run, is_wide)
        {
            batch.push_char(ch, true);
            if let Some(zw) = cell.zerowidth() {
                for &z in zw {
                    batch.push_char(z, false);
                }
            }
            continue;
        }

        if let Some(old) = current_run.take() {
            runs.push(old);
        }
        let mut text = String::with_capacity(if is_wide { 8 } else { 32 });
        text.push(ch);
        let mut run_len = ch.len_utf8();
        if let Some(zw) = cell.zerowidth() {
            for &z in zw {
                text.push(z);
                run_len += z.len_utf8();
            }
        }
        let mut style_run = text_run;
        style_run.len = run_len;
        current_run = Some(BatchedTextRun {
            line: display_line,
            col,
            cell_count: if is_wide { 2 } else { 1 },
            is_wide,
            text,
            style: style_run,
            font_size: style.font_size,
        });
    }

    if let Some(last) = current_run {
        runs.push(last);
    }

    let cursor = cursor_visible.then_some(CursorLayout {
        line: display_cursor_line,
        col: cursor_state.point.column.0,
        shape: cursor_state.shape,
        is_wide: cursor_is_wide,
        color: palette.cursor,
    });

    (rects, link_underlines, runs, cursor)
}

fn underline_style(flags: Flags, color: Hsla) -> Option<UnderlineStyle> {
    if flags.contains(Flags::UNDERCURL) {
        Some(UnderlineStyle {
            thickness: px(1.5),
            color: Some(color),
            wavy: true,
        })
    } else if flags.intersects(
        Flags::UNDERLINE
            | Flags::DOUBLE_UNDERLINE
            | Flags::DOTTED_UNDERLINE
            | Flags::DASHED_UNDERLINE,
    ) {
        Some(UnderlineStyle {
            thickness: px(1.0),
            color: Some(color),
            wavy: false,
        })
    } else {
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use orca_ui::OrcaTheme;

    #[test]
    fn layout_batches_adjacent_runs_and_handles_styles_and_wide_chars() {
        let session = TerminalSession::headless(30, 5, 1_000);
        session.feed_bytes(
            b"hello \x1b[1;31mbold\x1b[0m \x1b[3;4mital\x1b[0m \x1b[44m   \x1b[0m \xe4\xb8\xad\xf0\x9f\x9a\x80",
        );
        let style = TerminalElementStyle::new(TerminalPalette::from_theme(&OrcaTheme::dark()));
        let (rects, _links, runs, cursor) =
            layout_term(&session.term(), &style, true, true, None, None);

        // Background rect for `\x1b[44m   ` merged into a single rect of 3 cells.
        assert!(rects.iter().any(|r| r.cell_count == 3));
        // "hello " batched into a single run.
        assert!(runs.iter().any(|r| r.text.starts_with("hello")));
        // Bold run detected.
        assert!(
            runs.iter()
                .any(|r| r.text == "bold" && r.style.font.weight == FontWeight::BOLD)
        );
        // Italic + underline run detected.
        assert!(runs.iter().any(|r| {
            r.text == "ital"
                && r.style.font.style == FontStyle::Italic
                && r.style.underline.is_some()
        }));
        // Wide CJK + emoji isolated so they are never squished into 1 cell width.
        assert!(runs.iter().any(|r| r.text == "中" && r.is_wide));
        assert!(runs.iter().any(|r| r.text == "🚀" && r.is_wide));
        assert!(cursor.is_some());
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
