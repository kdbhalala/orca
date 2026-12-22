//! Terminal ANSI, 256-color cube, grayscale, and truecolor mapping backed by `OrcaTheme`.

use alacritty_terminal::vte::ansi::{Color, NamedColor, Rgb};
use gpui::{Hsla, Rgba};
use orca_theme::ThemeScheme;
use orca_ui::OrcaTheme;

/// Default 16-color palette pair tuned for dark and light monochrome Orca surfaces.
#[derive(Clone, Copy, Debug)]
pub struct TerminalPalette {
    pub foreground: Hsla,
    pub background: Hsla,
    pub cursor: Hsla,
    pub cursor_text: Hsla,
    pub selection_bg: Hsla,
    pub search_match_bg: Hsla,
    pub search_match_active_bg: Hsla,
    pub search_match_active_fg: Hsla,
    pub link: Hsla,
    pub ansi: [Hsla; 16],
}

impl TerminalPalette {
    #[must_use]
    pub fn from_theme(theme: &OrcaTheme) -> Self {
        let fg = theme.foreground();
        let bg = theme.background();
        let (
            ansi_hex,
            selection_bg,
            search_match_bg,
            search_match_active_bg,
            search_match_active_fg,
            link,
        ) = match theme.scheme() {
            ThemeScheme::Dark => (
                DARK_ANSI,
                hsla_rgba(0x3a, 0x46, 0x5c, 0.72),
                hsla_rgba(0xe5, 0xc0, 0x7b, 0.34),
                hsla_rgba(0xf5, 0x9e, 0x0b, 0.92),
                hsla_rgb(0x11, 0x13, 0x18),
                hsla_rgb(0x61, 0xaf, 0xef),
            ),
            ThemeScheme::Light => (
                LIGHT_ANSI,
                hsla_rgba(0xbf, 0xd4, 0xf2, 0.80),
                hsla_rgba(0xf5, 0x9e, 0x0b, 0.28),
                hsla_rgba(0xd9, 0x77, 0x06, 0.92),
                hsla_rgb(0xff, 0xff, 0xff),
                hsla_rgb(0x09, 0x69, 0xda),
            ),
        };
        let mut ansi = [fg; 16];
        for (slot, &[r, g, b]) in ansi.iter_mut().zip(ansi_hex.iter()) {
            *slot = hsla_rgb(r, g, b);
        }
        Self {
            foreground: fg,
            background: bg,
            cursor: fg,
            cursor_text: bg,
            selection_bg,
            search_match_bg,
            search_match_active_bg,
            search_match_active_fg,
            link,
            ansi,
        }
    }

    #[must_use]
    pub fn resolve(&self, color: Color) -> Hsla {
        match color {
            Color::Spec(Rgb { r, g, b }) => hsla_rgb(r, g, b),
            Color::Indexed(idx) => self.resolve_indexed(idx),
            Color::Named(named) => self.resolve_named(named),
        }
    }

    #[must_use]
    pub fn is_default_bg(&self, color: Color) -> bool {
        matches!(color, Color::Named(NamedColor::Background))
    }

    /// Returns `true` when the terminal's own background color is visually dark.
    /// Used so pane card headers and borders follow terminal surface polarity
    /// rather than the surrounding app theme (per `docs/STYLEGUIDE.md`).
    #[must_use]
    pub fn is_dark_surface(&self) -> bool {
        let rgb = self.background.to_rgb();
        let lum = 0.2126 * rgb.r + 0.7152 * rgb.g + 0.0722 * rgb.b;
        lum < 0.5
    }

    /// Header foreground/muted/border colors derived from the terminal's own background polarity.
    #[must_use]
    pub fn pane_header_colors(&self, focused: bool) -> (Hsla, Hsla, Hsla) {
        if self.is_dark_surface() {
            let fg = if focused {
                hsla_rgba(0xe6, 0xe9, 0xef, 0.92)
            } else {
                hsla_rgba(0xa1, 0xa8, 0xb5, 0.72)
            };
            let muted = hsla_rgba(0x9a, 0xa1, 0xad, 0.68);
            let border = hsla_rgba(0xff, 0xff, 0xff, 0.09);
            (fg, muted, border)
        } else {
            let fg = if focused {
                hsla_rgba(0x18, 0x18, 0x1b, 0.92)
            } else {
                hsla_rgba(0x52, 0x52, 0x5b, 0.78)
            };
            let muted = hsla_rgba(0x52, 0x52, 0x5b, 0.72);
            let border = hsla_rgba(0x00, 0x00, 0x00, 0.10);
            (fg, muted, border)
        }
    }

    #[must_use]
    pub fn resolve_indexed(&self, idx: u8) -> Hsla {
        match idx {
            0..=15 => self.ansi[idx as usize],
            // 6x6x6 xterm color cube (16..=231)
            16..=231 => {
                let offset = idx - 16;
                let r = xterm_cube_component(offset / 36);
                let g = xterm_cube_component((offset % 36) / 6);
                let b = xterm_cube_component(offset % 6);
                hsla_rgb(r, g, b)
            }
            // 24-step grayscale ramp (232..=255)
            232..=255 => {
                let level = 8 + (idx - 232) * 10;
                hsla_rgb(level, level, level)
            }
        }
    }

    #[must_use]
    pub fn resolve_named(&self, named: NamedColor) -> Hsla {
        match named {
            NamedColor::Black => self.ansi[0],
            NamedColor::Red => self.ansi[1],
            NamedColor::Green => self.ansi[2],
            NamedColor::Yellow => self.ansi[3],
            NamedColor::Blue => self.ansi[4],
            NamedColor::Magenta => self.ansi[5],
            NamedColor::Cyan => self.ansi[6],
            NamedColor::White => self.ansi[7],
            NamedColor::BrightBlack => self.ansi[8],
            NamedColor::BrightRed => self.ansi[9],
            NamedColor::BrightGreen => self.ansi[10],
            NamedColor::BrightYellow => self.ansi[11],
            NamedColor::BrightBlue => self.ansi[12],
            NamedColor::BrightMagenta => self.ansi[13],
            NamedColor::BrightCyan => self.ansi[14],
            NamedColor::BrightWhite => self.ansi[15],
            NamedColor::Foreground | NamedColor::BrightForeground => self.foreground,
            NamedColor::DimForeground => dim_color(self.foreground),
            NamedColor::Background => self.background,
            NamedColor::Cursor => self.cursor,
            NamedColor::DimBlack => dim_color(self.ansi[0]),
            NamedColor::DimRed => dim_color(self.ansi[1]),
            NamedColor::DimGreen => dim_color(self.ansi[2]),
            NamedColor::DimYellow => dim_color(self.ansi[3]),
            NamedColor::DimBlue => dim_color(self.ansi[4]),
            NamedColor::DimMagenta => dim_color(self.ansi[5]),
            NamedColor::DimCyan => dim_color(self.ansi[6]),
            NamedColor::DimWhite => dim_color(self.ansi[7]),
        }
    }
}

#[must_use]
pub fn dim_color(mut color: Hsla) -> Hsla {
    color.a *= 0.66;
    color
}

const fn xterm_cube_component(step: u8) -> u8 {
    if step == 0 { 0 } else { 55 + step * 40 }
}

fn hsla_rgb(r: u8, g: u8, b: u8) -> Hsla {
    hsla_rgba(r, g, b, 1.0)
}

fn hsla_rgba(r: u8, g: u8, b: u8, a: f32) -> Hsla {
    Rgba {
        r: f32::from(r) / 255.0,
        g: f32::from(g) / 255.0,
        b: f32::from(b) / 255.0,
        a,
    }
    .into()
}

// Balanced dark-surface ANSI colors (legible on dark Orca canvas).
const DARK_ANSI: [[u8; 3]; 16] = [
    [0x2e, 0x34, 0x40], // black
    [0xe0, 0x6c, 0x75], // red
    [0x98, 0xc3, 0x79], // green
    [0xe5, 0xc0, 0x7b], // yellow
    [0x61, 0xaf, 0xef], // blue
    [0xc6, 0x78, 0xdd], // magenta
    [0x56, 0xb6, 0xc2], // cyan
    [0xab, 0xb2, 0xbf], // white
    [0x5c, 0x63, 0x70], // bright black
    [0xef, 0x86, 0x8f], // bright red
    [0xb0, 0xd8, 0x95], // bright green
    [0xf0, 0xd1, 0x97], // bright yellow
    [0x80, 0xc1, 0xf7], // bright blue
    [0xd6, 0x94, 0xe8], // bright magenta
    [0x76, 0xc8, 0xd3], // bright cyan
    [0xe6, 0xe9, 0xef], // bright white
];

// High-contrast light-surface ANSI colors (legible on light Orca canvas).
const LIGHT_ANSI: [[u8; 3]; 16] = [
    [0x24, 0x29, 0x2f], // black
    [0xcf, 0x22, 0x2e], // red
    [0x1a, 0x7f, 0x37], // green
    [0x9a, 0x67, 0x00], // yellow
    [0x09, 0x69, 0xda], // blue
    [0x82, 0x50, 0xdf], // magenta
    [0x1b, 0x7c, 0x83], // cyan
    [0x6e, 0x77, 0x81], // white
    [0x57, 0x60, 0x6a], // bright black
    [0xa4, 0x0e, 0x26], // bright red
    [0x11, 0x63, 0x29], // bright green
    [0x7d, 0x4e, 0x00], // bright yellow
    [0x05, 0x50, 0xae], // bright blue
    [0x66, 0x39, 0xba], // bright magenta
    [0x31, 0x92, 0xaa], // bright cyan
    [0x1f, 0x23, 0x28], // bright white
];

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn resolves_xterm_cube_and_grayscale_ramp() {
        let palette = TerminalPalette::from_theme(&OrcaTheme::dark());
        // 16 = rgb(0, 0, 0)
        assert_eq!(palette.resolve_indexed(16), hsla_rgb(0, 0, 0));
        // 196 = index 180 = 5 * 36 -> rgb(255, 0, 0)
        assert_eq!(palette.resolve_indexed(196), hsla_rgb(255, 0, 0));
        // 231 = rgb(255, 255, 255)
        assert_eq!(palette.resolve_indexed(231), hsla_rgb(255, 255, 255));
        // 232 = level 8, 255 = level 238
        assert_eq!(palette.resolve_indexed(232), hsla_rgb(8, 8, 8));
        assert_eq!(palette.resolve_indexed(255), hsla_rgb(238, 238, 238));
    }
}
