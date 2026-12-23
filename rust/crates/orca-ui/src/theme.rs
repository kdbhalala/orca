//! GPUI theme adapter backed exclusively by `orca-theme` generated tokens.

use gpui::{App, BoxShadow, Global, Hsla, Rgba as GpuiRgba, point, px};
use orca_theme::{
    ColorValue, FontTokens, RadiusTokens, Rgba, Shadow, ShadowLayer, SpacingTokens,
    StyleguideRules, ThemeScheme, ThemeTokens, parse_css_color,
};

/// Convert an `orca-theme` sRGB color to GPUI's `Hsla`.
#[must_use]
pub fn orca_rgba_to_hsla(c: Rgba) -> Hsla {
    GpuiRgba {
        r: c.r.clamp(0.0, 1.0),
        g: c.g.clamp(0.0, 1.0),
        b: c.b.clamp(0.0, 1.0),
        a: c.a.clamp(0.0, 1.0),
    }
    .into()
}

/// Apply an alpha override to an `orca-theme` color without inventing a new hue.
#[must_use]
pub fn with_alpha(c: Rgba, alpha: f32) -> Rgba {
    Rgba::new(c.r, c.g, c.b, alpha.clamp(0.0, 1.0))
}

/// Convert CSS `box-shadow` layers from `orca-theme` into GPUI `BoxShadow` values.
#[must_use]
pub fn to_box_shadows(shadow: Shadow) -> Vec<BoxShadow> {
    shadow
        .layers
        .iter()
        .copied()
        .map(shadow_layer_to_gpui)
        .collect()
}

fn shadow_layer_to_gpui(layer: ShadowLayer) -> BoxShadow {
    BoxShadow {
        color: orca_rgba_to_hsla(layer.color),
        offset: point(px(layer.offset_x), px(layer.offset_y)),
        blur_radius: px(layer.blur),
        spread_radius: px(layer.spread),
        inset: layer.inset,
    }
}

/// Security-surface palette sourced from `--orca-security-*` tokens in `orca-theme`.
/// Plugin themes must not restyle dialogs or approval cards that use this surface.
#[derive(Clone, Copy, Debug)]
pub struct SecurityPalette {
    pub background: Hsla,
    pub foreground: Hsla,
    pub card: Hsla,
    pub card_foreground: Hsla,
    pub popover: Hsla,
    pub popover_foreground: Hsla,
    pub primary: Hsla,
    pub primary_foreground: Hsla,
    pub secondary: Hsla,
    pub secondary_foreground: Hsla,
    pub muted: Hsla,
    pub muted_foreground: Hsla,
    pub accent: Hsla,
    pub accent_foreground: Hsla,
    pub border: Hsla,
    pub input: Hsla,
    pub ring: Hsla,
    pub dialog_surface: Hsla,
    pub floating_surface: Hsla,
}

impl SecurityPalette {
    #[must_use]
    pub fn from_tokens(tokens: &ThemeTokens) -> Self {
        let raw = |name: &str, fallback: ColorValue| -> Rgba {
            tokens
                .raw_token(name)
                .and_then(parse_css_color)
                .or_else(|| fallback.as_rgba())
                .unwrap_or(Rgba::BLACK)
        };
        let c = &tokens.colors;
        Self {
            background: orca_rgba_to_hsla(raw("--orca-security-background", c.background)),
            foreground: orca_rgba_to_hsla(raw("--orca-security-foreground", c.foreground)),
            card: orca_rgba_to_hsla(raw("--orca-security-card", c.card)),
            card_foreground: orca_rgba_to_hsla(raw(
                "--orca-security-card-foreground",
                c.card_foreground,
            )),
            popover: orca_rgba_to_hsla(raw("--orca-security-popover", c.popover)),
            popover_foreground: orca_rgba_to_hsla(raw(
                "--orca-security-popover-foreground",
                c.popover_foreground,
            )),
            primary: orca_rgba_to_hsla(raw("--orca-security-primary", c.primary)),
            primary_foreground: orca_rgba_to_hsla(raw(
                "--orca-security-primary-foreground",
                c.primary_foreground,
            )),
            secondary: orca_rgba_to_hsla(raw("--orca-security-secondary", c.secondary)),
            secondary_foreground: orca_rgba_to_hsla(raw(
                "--orca-security-secondary-foreground",
                c.secondary_foreground,
            )),
            muted: orca_rgba_to_hsla(raw("--orca-security-muted", c.muted)),
            muted_foreground: orca_rgba_to_hsla(raw(
                "--orca-security-muted-foreground",
                c.muted_foreground,
            )),
            accent: orca_rgba_to_hsla(raw("--orca-security-accent", c.accent)),
            accent_foreground: orca_rgba_to_hsla(raw(
                "--orca-security-accent-foreground",
                c.accent_foreground,
            )),
            border: orca_rgba_to_hsla(raw("--orca-security-border", c.border)),
            input: orca_rgba_to_hsla(raw("--orca-security-input", c.input)),
            ring: orca_rgba_to_hsla(raw("--orca-security-ring", c.ring)),
            dialog_surface: orca_rgba_to_hsla(raw(
                "--orca-security-dialog-surface",
                c.dialog_surface,
            )),
            floating_surface: orca_rgba_to_hsla(raw(
                "--orca-security-floating-surface",
                c.floating_surface,
            )),
        }
    }
}

/// Active GPUI theme resolved from `orca-theme`.
#[derive(Clone, Debug)]
pub struct OrcaTheme {
    pub tokens: ThemeTokens,
    pub styleguide: StyleguideRules,
    pub security: SecurityPalette,
    pub tab_contrast_mix: f32,
    pub pill_hover_mix: f32,
    pub pill_active_unfocused_mix: f32,
}

impl Global for OrcaTheme {}

impl Default for OrcaTheme {
    fn default() -> Self {
        Self::dark()
    }
}

impl OrcaTheme {
    #[must_use]
    pub fn for_scheme(scheme: ThemeScheme) -> Self {
        let tokens = ThemeTokens::for_scheme(scheme);
        let security = SecurityPalette::from_tokens(&tokens);
        let tab_contrast_mix = parse_percent_token(&tokens, "--tab-contrast-mix").unwrap_or(14.0);
        let pill_hover_mix = parse_percent_token(&tokens, "--pill-hover-mix").unwrap_or(5.0);
        let pill_active_unfocused_mix =
            parse_percent_token(&tokens, "--pill-active-unfocused-mix").unwrap_or(35.0);
        Self {
            tokens,
            styleguide: orca_theme::STYLEGUIDE,
            security,
            tab_contrast_mix,
            pill_hover_mix,
            pill_active_unfocused_mix,
        }
    }

    #[must_use]
    pub fn light() -> Self {
        Self::for_scheme(ThemeScheme::Light)
    }

    #[must_use]
    pub fn dark() -> Self {
        Self::for_scheme(ThemeScheme::Dark)
    }

    #[must_use]
    pub fn from_app(cx: &App) -> Self {
        cx.try_global::<Self>().cloned().unwrap_or_default()
    }

    #[must_use]
    pub const fn scheme(&self) -> ThemeScheme {
        self.tokens.scheme
    }

    #[must_use]
    pub const fn is_dark(&self) -> bool {
        matches!(self.tokens.scheme, ThemeScheme::Dark)
    }

    #[must_use]
    pub const fn spacing(&self) -> &SpacingTokens {
        &self.tokens.spacing
    }

    #[must_use]
    pub const fn radii(&self) -> &RadiusTokens {
        &self.tokens.radii
    }

    #[must_use]
    pub const fn fonts(&self) -> &FontTokens {
        &self.tokens.fonts
    }

    fn resolved(&self, value: ColorValue, fallback: Rgba) -> Rgba {
        value.as_rgba().unwrap_or(fallback)
    }

    #[must_use]
    pub fn rgba_background(&self) -> Rgba {
        self.resolved(self.tokens.colors.background, Rgba::BLACK)
    }

    #[must_use]
    pub fn rgba_foreground(&self) -> Rgba {
        self.resolved(self.tokens.colors.foreground, Rgba::WHITE)
    }

    #[must_use]
    pub fn background(&self) -> Hsla {
        orca_rgba_to_hsla(self.rgba_background())
    }

    #[must_use]
    pub fn foreground(&self) -> Hsla {
        orca_rgba_to_hsla(self.rgba_foreground())
    }

    #[must_use]
    pub fn card(&self) -> Hsla {
        orca_rgba_to_hsla(self.resolved(self.tokens.colors.card, self.rgba_background()))
    }

    #[must_use]
    pub fn card_foreground(&self) -> Hsla {
        orca_rgba_to_hsla(self.resolved(self.tokens.colors.card_foreground, self.rgba_foreground()))
    }

    #[must_use]
    pub fn popover(&self) -> Hsla {
        orca_rgba_to_hsla(self.resolved(self.tokens.colors.popover, self.rgba_background()))
    }

    #[must_use]
    pub fn popover_foreground(&self) -> Hsla {
        orca_rgba_to_hsla(self.resolved(
            self.tokens.colors.popover_foreground,
            self.rgba_foreground(),
        ))
    }

    #[must_use]
    pub fn primary(&self) -> Hsla {
        orca_rgba_to_hsla(self.resolved(self.tokens.colors.primary, self.rgba_foreground()))
    }

    #[must_use]
    pub fn primary_foreground(&self) -> Hsla {
        orca_rgba_to_hsla(self.resolved(
            self.tokens.colors.primary_foreground,
            self.rgba_background(),
        ))
    }

    #[must_use]
    pub fn secondary(&self) -> Hsla {
        orca_rgba_to_hsla(self.resolved(self.tokens.colors.secondary, self.rgba_background()))
    }

    #[must_use]
    pub fn secondary_foreground(&self) -> Hsla {
        orca_rgba_to_hsla(self.resolved(
            self.tokens.colors.secondary_foreground,
            self.rgba_foreground(),
        ))
    }

    #[must_use]
    pub fn muted(&self) -> Hsla {
        orca_rgba_to_hsla(self.resolved(self.tokens.colors.muted, self.rgba_background()))
    }

    #[must_use]
    pub fn muted_foreground(&self) -> Hsla {
        orca_rgba_to_hsla(
            self.resolved(self.tokens.colors.muted_foreground, self.rgba_foreground()),
        )
    }

    #[must_use]
    pub fn accent(&self) -> Hsla {
        orca_rgba_to_hsla(self.resolved(self.tokens.colors.accent, self.rgba_background()))
    }

    #[must_use]
    pub fn accent_foreground(&self) -> Hsla {
        orca_rgba_to_hsla(
            self.resolved(self.tokens.colors.accent_foreground, self.rgba_foreground()),
        )
    }

    #[must_use]
    pub fn destructive(&self) -> Hsla {
        orca_rgba_to_hsla(self.resolved(self.tokens.colors.destructive, self.rgba_foreground()))
    }

    #[must_use]
    pub fn destructive_foreground(&self) -> Hsla {
        orca_rgba_to_hsla(self.resolved(
            self.tokens.colors.destructive_foreground,
            self.rgba_background(),
        ))
    }

    #[must_use]
    pub fn border(&self) -> Hsla {
        orca_rgba_to_hsla(self.resolved(self.tokens.colors.border, self.rgba_foreground()))
    }

    #[must_use]
    pub fn input_border(&self) -> Hsla {
        orca_rgba_to_hsla(self.resolved(self.tokens.colors.input, self.rgba_foreground()))
    }

    #[must_use]
    pub fn input_surface(&self) -> Hsla {
        if self.is_dark() {
            let base = self.rgba_background();
            let input = self.resolved(self.tokens.colors.input, base);
            orca_rgba_to_hsla(input.mix(base, 30.0))
        } else {
            self.background()
        }
    }

    #[must_use]
    pub fn ring(&self) -> Hsla {
        orca_rgba_to_hsla(self.resolved(self.tokens.colors.ring, self.rgba_foreground()))
    }

    #[must_use]
    pub fn editor_surface(&self) -> Hsla {
        orca_rgba_to_hsla(self.resolved(self.tokens.colors.editor_surface, self.rgba_background()))
    }

    #[must_use]
    pub fn dialog_surface(&self) -> Hsla {
        orca_rgba_to_hsla(self.resolved(self.tokens.colors.dialog_surface, self.rgba_background()))
    }

    #[must_use]
    pub fn floating_border(&self) -> Hsla {
        orca_rgba_to_hsla(self.resolved(self.tokens.colors.floating_border, self.rgba_foreground()))
    }

    #[must_use]
    pub fn menu_border(&self) -> Hsla {
        orca_rgba_to_hsla(self.resolved(self.tokens.colors.menu_border, self.rgba_foreground()))
    }

    #[must_use]
    pub fn menu_separator(&self) -> Hsla {
        orca_rgba_to_hsla(self.resolved(self.tokens.colors.menu_separator, self.rgba_foreground()))
    }

    /// `--shell-frame` resolves to `--worktree-sidebar` in `main.css`.
    #[must_use]
    pub fn shell_frame(&self) -> Hsla {
        orca_rgba_to_hsla(
            self.resolved(self.tokens.colors.worktree_sidebar, self.rgba_background()),
        )
    }

    #[must_use]
    pub fn worktree_sidebar_foreground(&self) -> Hsla {
        orca_rgba_to_hsla(self.resolved(
            self.tokens.colors.worktree_sidebar_foreground,
            self.rgba_foreground(),
        ))
    }

    #[must_use]
    pub fn worktree_sidebar_accent(&self) -> Hsla {
        orca_rgba_to_hsla(self.resolved(
            self.tokens.colors.worktree_sidebar_accent,
            self.rgba_background(),
        ))
    }

    #[must_use]
    pub fn worktree_sidebar_border(&self) -> Hsla {
        orca_rgba_to_hsla(self.resolved(
            self.tokens.colors.worktree_sidebar_border,
            self.rgba_foreground(),
        ))
    }

    #[must_use]
    pub fn worktree_sidebar_section_divider(&self) -> Hsla {
        orca_rgba_to_hsla(self.resolved(
            self.tokens.colors.worktree_sidebar_section_divider,
            self.rgba_foreground(),
        ))
    }

    #[must_use]
    pub fn sidebar_border(&self) -> Hsla {
        orca_rgba_to_hsla(self.resolved(self.tokens.colors.sidebar_border, self.rgba_foreground()))
    }

    #[must_use]
    pub fn split_divider(&self) -> Hsla {
        orca_rgba_to_hsla(self.resolved(self.tokens.colors.split_divider, self.rgba_foreground()))
    }

    #[must_use]
    pub fn split_divider_hover(&self) -> Hsla {
        orca_rgba_to_hsla(self.resolved(
            self.tokens.colors.split_divider_hover,
            self.rgba_foreground(),
        ))
    }

    #[must_use]
    pub fn app_canvas(&self) -> Hsla {
        orca_rgba_to_hsla(self.resolved(self.tokens.colors.app_canvas, self.rgba_background()))
    }

    #[must_use]
    pub fn tab_active(&self) -> Hsla {
        let base = self.rgba_background();
        let fg = self.rgba_foreground();
        orca_rgba_to_hsla(fg.mix(base, self.tab_contrast_mix))
    }

    #[must_use]
    pub fn tab_active_unfocused(&self) -> Hsla {
        let base = self.rgba_background();
        let strip_mix = if self.is_dark() {
            Rgba::WHITE.mix(base, 4.0)
        } else {
            Rgba::BLACK.mix(base, 4.0)
        };
        let active = self.rgba_foreground().mix(base, self.tab_contrast_mix);
        orca_rgba_to_hsla(active.mix(strip_mix, self.pill_active_unfocused_mix))
    }

    #[must_use]
    pub fn tab_hover(&self) -> Hsla {
        let base = self.rgba_background();
        orca_rgba_to_hsla(self.rgba_foreground().mix(base, self.pill_hover_mix))
    }

    #[must_use]
    pub fn callout_note(&self) -> Hsla {
        orca_rgba_to_hsla(self.resolved(self.tokens.colors.callout_note, self.rgba_foreground()))
    }

    #[must_use]
    pub fn callout_important(&self) -> Hsla {
        orca_rgba_to_hsla(
            self.resolved(self.tokens.colors.callout_important, self.rgba_foreground()),
        )
    }

    /// Selection highlight derived from `--callout-note` mixed with the surface polarity,
    /// matching the contrast used in the terminal selection palette.
    #[must_use]
    pub fn selection_bg(&self) -> Hsla {
        let base = if self.is_dark() {
            self.resolved(self.tokens.colors.input, self.rgba_background())
        } else {
            self.rgba_background()
        };
        let accent = self
            .tokens
            .raw_token("--callout-note")
            .and_then(parse_css_color)
            .unwrap_or_else(|| self.resolved(self.tokens.colors.ring, self.rgba_foreground()));
        let pct = if self.is_dark() { 45.0 } else { 25.0 };
        orca_rgba_to_hsla(accent.mix(base, pct))
    }

    /// Mirrors `.jump-palette-item[data-selected='true']` subtle foreground mix.
    #[must_use]
    pub fn palette_selected_surface(&self) -> Hsla {
        let base = self.resolved(self.tokens.colors.popover, self.rgba_background());
        let mix_pct = if self.is_dark() { 14.0 } else { 10.0 };
        orca_rgba_to_hsla(self.rgba_foreground().mix(base, mix_pct))
    }

    #[must_use]
    pub fn strip_border(&self) -> Hsla {
        orca_rgba_to_hsla(self.resolved(self.tokens.colors.strip_border, self.rgba_foreground()))
    }

    #[must_use]
    pub fn notice_surface(&self) -> Hsla {
        orca_rgba_to_hsla(self.resolved(self.tokens.colors.notice_surface, self.rgba_background()))
    }

    #[must_use]
    pub fn notice_border(&self) -> Hsla {
        orca_rgba_to_hsla(self.resolved(self.tokens.colors.notice_border, self.rgba_foreground()))
    }

    #[must_use]
    pub fn notice_description(&self) -> Hsla {
        orca_rgba_to_hsla(self.resolved(
            self.tokens.colors.notice_description,
            self.rgba_foreground(),
        ))
    }

    #[must_use]
    pub fn status_success(&self) -> Hsla {
        orca_rgba_to_hsla(self.resolved(self.tokens.colors.status_success, self.rgba_foreground()))
    }

    #[must_use]
    pub fn status_success_background(&self) -> Hsla {
        let fg = self.resolved(self.tokens.colors.status_success, self.rgba_foreground());
        orca_rgba_to_hsla(with_alpha(fg, 0.12))
    }

    #[must_use]
    pub fn status_success_border(&self) -> Hsla {
        let fg = self.resolved(self.tokens.colors.status_success, self.rgba_foreground());
        orca_rgba_to_hsla(with_alpha(fg, 0.30))
    }

    #[must_use]
    pub fn status_warning(&self) -> Hsla {
        orca_rgba_to_hsla(self.resolved(self.tokens.colors.status_warning, self.rgba_foreground()))
    }

    #[must_use]
    pub fn status_warning_text(&self) -> Hsla {
        orca_rgba_to_hsla(self.resolved(
            self.tokens.colors.status_warning_text,
            self.rgba_foreground(),
        ))
    }

    #[must_use]
    pub fn status_warning_background(&self) -> Hsla {
        let fg = self.resolved(self.tokens.colors.status_warning, self.rgba_foreground());
        orca_rgba_to_hsla(with_alpha(fg, 0.12))
    }

    #[must_use]
    pub fn status_warning_border(&self) -> Hsla {
        let fg = self.resolved(self.tokens.colors.status_warning, self.rgba_foreground());
        orca_rgba_to_hsla(with_alpha(fg, 0.30))
    }

    #[must_use]
    pub fn git_added(&self) -> Hsla {
        orca_rgba_to_hsla(self.resolved(
            self.tokens.colors.git_decoration_added,
            self.rgba_foreground(),
        ))
    }

    #[must_use]
    pub fn git_modified(&self) -> Hsla {
        orca_rgba_to_hsla(self.resolved(
            self.tokens.colors.git_decoration_modified,
            self.rgba_foreground(),
        ))
    }

    #[must_use]
    pub fn git_renamed(&self) -> Hsla {
        orca_rgba_to_hsla(self.resolved(
            self.tokens.colors.git_decoration_renamed,
            self.rgba_foreground(),
        ))
    }

    #[must_use]
    pub fn git_deleted(&self) -> Hsla {
        orca_rgba_to_hsla(self.resolved(
            self.tokens.colors.git_decoration_deleted,
            self.rgba_foreground(),
        ))
    }

    #[must_use]
    pub fn media_scrim(&self) -> Hsla {
        let alpha = if self.is_dark() { 0.55 } else { 0.35 };
        orca_rgba_to_hsla(with_alpha(Rgba::BLACK, alpha))
    }

    #[must_use]
    pub fn floating_shadows(&self) -> Vec<BoxShadow> {
        to_box_shadows(self.tokens.shadows.floating)
    }

    #[must_use]
    pub fn notice_shadows(&self) -> Vec<BoxShadow> {
        to_box_shadows(self.tokens.shadows.notice)
    }

    #[must_use]
    pub fn banner_shadows(&self) -> Vec<BoxShadow> {
        to_box_shadows(self.tokens.shadows.bot_home_banner)
    }
}

fn parse_percent_token(tokens: &ThemeTokens, name: &str) -> Option<f32> {
    tokens
        .raw_token(name)?
        .trim()
        .strip_suffix('%')?
        .trim()
        .parse::<f32>()
        .ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn theme_uses_orca_theme_tokens_for_both_schemes() {
        let light = OrcaTheme::light();
        let dark = OrcaTheme::dark();
        assert!(!light.is_dark());
        assert!(dark.is_dark());
        assert_ne!(light.background(), dark.background());
        assert_ne!(light.security.background, dark.security.background);
        assert_eq!(
            light.radii().shell_card,
            orca_theme::RADIUS_TOKENS.shell_card
        );
        assert_eq!(
            dark.spacing().app_header_height,
            orca_theme::SPACING_TOKENS.app_header_height
        );
        assert!(!dark.floating_shadows().is_empty());
        assert!(!dark.notice_shadows().is_empty());
    }
}
