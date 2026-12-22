//! Single-lock layout pass converting `alacritty_terminal::Term` renderable content
//! into merged background rects, link underlines, batched glyph runs, and cursor metadata.

use std::mem;
use std::sync::Arc;

use alacritty_terminal::grid::Dimensions;
use alacritty_terminal::sync::FairMutex;
use alacritty_terminal::term::Term;
use alacritty_terminal::term::cell::Flags;
use alacritty_terminal::vte::ansi::{Color, CursorShape, NamedColor};
use gpui::{
    Font, FontFeatures, FontStyle, FontWeight, Hsla, StrikethroughStyle, TextRun, UnderlineStyle,
    px,
};

use crate::colors::dim_color;
use crate::element::TerminalElementStyle;
use crate::links::HoveredLink;
use crate::search::{MatchHighlight, SearchHighlights};
use crate::session::TermEventProxy;

#[derive(Clone, Debug, PartialEq)]
pub(crate) struct LayoutRect {
    pub(crate) line: i32,
    pub(crate) col: i32,
    pub(crate) cell_count: usize,
    pub(crate) color: Hsla,
}

#[derive(Debug)]
pub(crate) struct BatchedTextRun {
    pub(crate) line: i32,
    pub(crate) col: i32,
    pub(crate) cell_count: usize,
    pub(crate) is_wide: bool,
    pub(crate) text: String,
    pub(crate) style: TextRun,
    pub(crate) font_size: gpui::Pixels,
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
pub(crate) struct CursorLayout {
    pub(crate) line: i32,
    pub(crate) col: usize,
    pub(crate) shape: CursorShape,
    pub(crate) is_wide: bool,
    pub(crate) color: Hsla,
}

pub(crate) struct TermLayoutOutput {
    pub(crate) rects: Vec<LayoutRect>,
    pub(crate) link_underlines: Vec<LayoutRect>,
    pub(crate) runs: Vec<BatchedTextRun>,
    pub(crate) cursor: Option<CursorLayout>,
    pub(crate) display_offset: i32,
    pub(crate) screen_lines: i32,
}

pub(crate) fn layout_term(
    term: &Arc<FairMutex<Term<TermEventProxy>>>,
    style: &TerminalElementStyle,
    focused: bool,
    show_cursor: bool,
    search_highlights: Option<&SearchHighlights>,
    hovered_link: Option<&HoveredLink>,
) -> TermLayoutOutput {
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

    TermLayoutOutput {
        rects,
        link_underlines,
        runs,
        cursor,
        display_offset,
        screen_lines,
    }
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
    use crate::colors::TerminalPalette;
    use crate::search::{SearchState, find_matches};
    use crate::session::TerminalSession;
    use orca_ui::OrcaTheme;

    #[test]
    fn layout_batches_adjacent_runs_and_handles_styles_and_wide_chars() {
        let session = TerminalSession::headless(30, 5, 1_000);
        session.feed_bytes(
            b"hello \x1b[1;31mbold\x1b[0m \x1b[3;4mital\x1b[0m \x1b[44m   \x1b[0m \xe4\xb8\xad\xf0\x9f\x9a\x80",
        );
        let style = TerminalElementStyle::new(TerminalPalette::from_theme(&OrcaTheme::dark()));
        let out = layout_term(&session.term(), &style, true, true, None, None);

        assert!(out.rects.iter().any(|r| r.cell_count == 3));
        assert!(out.runs.iter().any(|r| r.text.starts_with("hello")));
        assert!(
            out.runs
                .iter()
                .any(|r| r.text == "bold" && r.style.font.weight == FontWeight::BOLD)
        );
        assert!(out.runs.iter().any(|r| {
            r.text == "ital"
                && r.style.font.style == FontStyle::Italic
                && r.style.underline.is_some()
        }));
        assert!(out.runs.iter().any(|r| r.text == "中" && r.is_wide));
        assert!(out.runs.iter().any(|r| r.text == "🚀" && r.is_wide));
        assert!(out.cursor.is_some());
    }

    #[test]
    fn search_highlight_aligns_on_bold_colored_prompt() {
        let session = TerminalSession::headless(48, 4, 1_000);
        session.feed_bytes(b"\x1b[1;32mdemo@orca\x1b[0m \x1b[1;34m~/src/orca\x1b[0m");
        let mut search = SearchState::new();
        search.open();
        search.query = "orca".to_owned();
        {
            let term = session.term();
            let guard = term.lock();
            search.matches = find_matches(&guard, "orca", false, false).expect("search matches");
            search.active_index = None;
        }
        assert_eq!(search.matches.len(), 2);
        // "demo@orca" -> cols 5..=8, "~/src/orca" -> cols 16..=19
        assert_eq!(search.matches[0].start.column.0, 5);
        assert_eq!(search.matches[0].end.column.0, 8);
        assert_eq!(search.matches[1].start.column.0, 16);
        assert_eq!(search.matches[1].end.column.0, 19);

        let highlights = SearchHighlights::from_state(&search);
        let style = TerminalElementStyle::new(TerminalPalette::from_theme(&OrcaTheme::dark()));
        let out = layout_term(
            &session.term(),
            &style,
            true,
            false,
            highlights.as_ref(),
            None,
        );
        assert_eq!(out.rects.len(), 2);
        assert_eq!(
            (out.rects[0].line, out.rects[0].col, out.rects[0].cell_count),
            (0, 5, 4)
        );
        assert_eq!(
            (out.rects[1].line, out.rects[1].col, out.rects[1].cell_count),
            (0, 16, 4)
        );
    }
}
