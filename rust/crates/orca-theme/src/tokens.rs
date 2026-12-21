use crate::color::{ColorValue, Rgba};
use crate::generated;

/// Active appearance scheme matching `:root` (light) and `.dark` (dark) in `main.css`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum ThemeScheme {
    Light,
    Dark,
}

/// Raw CSS custom property entry captured verbatim from `src/renderer/src/assets/main.css`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct CssTokenEntry {
    pub name: &'static str,
    pub value: &'static str,
}

/// Font size token pairing CSS `rem`, computed `px` (at 16px root), and unitless line-height.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct FontSize {
    pub rem: f32,
    pub px: f32,
    pub line_height: f32,
}

/// Single layer of a CSS `box-shadow` token.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ShadowLayer {
    pub offset_x: f32,
    pub offset_y: f32,
    pub blur: f32,
    pub spread: f32,
    pub color: Rgba,
    pub inset: bool,
}

/// Elevation shadow token composed of one or more CSS shadow layers.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Shadow {
    pub layers: &'static [ShadowLayer],
}

/// Layout spacing tokens in logical pixels derived from `main.css`.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct SpacingTokens {
    pub workspace_tab_row_height: f32,
    pub card_gutter: f32,
    pub pane_card_gap: f32,
    pub tab_strip_gap: f32,
    pub tab_strip_inset: f32,
    pub pill_height: f32,
    pub split_tab_strip_height: f32,
    pub pane_card_header_height: f32,
    pub divider_grab_reach: f32,
    pub app_header_height: f32,
    pub shell_card_inset: f32,
    pub chat_content_max_width: f32,
}

/// Border-radius scale in logical pixels derived from `--radius` in `main.css`.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct RadiusTokens {
    pub base: f32,
    pub sm: f32,
    pub md: f32,
    pub lg: f32,
    pub xl: f32,
    pub xl2: f32,
    pub xl3: f32,
    pub xl4: f32,
    pub shell_card: f32,
}

/// Custom font-size tokens from `@theme` and font-family stacks from `:root`.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct FontTokens {
    pub xs2: FontSize,
    pub xs3: FontSize,
    pub settings_detail: FontSize,
    pub settings_heading: FontSize,
    pub chat_code: FontSize,
    pub app_font_family: &'static str,
    pub font_sans: &'static str,
    pub font_mono: &'static str,
}

/// Elevation shadows matching `main.css` (`--shadow-floating`, `--notice-shadow`, `--bot-home-banner-shadow`).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ShadowTokens {
    pub floating: Shadow,
    pub notice: Shadow,
    pub bot_home_banner: Shadow,
}

/// Semantic color palette mirroring `src/renderer/src/assets/main.css` `:root` / `.dark`.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ThemeColors {
    pub background: ColorValue,
    pub foreground: ColorValue,
    pub card: ColorValue,
    pub card_foreground: ColorValue,
    pub popover: ColorValue,
    pub popover_foreground: ColorValue,
    pub primary: ColorValue,
    pub primary_foreground: ColorValue,
    pub secondary: ColorValue,
    pub secondary_foreground: ColorValue,
    pub muted: ColorValue,
    pub muted_foreground: ColorValue,
    pub quiet_banner_surface: ColorValue,
    pub accent: ColorValue,
    pub accent_foreground: ColorValue,
    pub destructive: ColorValue,
    pub destructive_foreground: ColorValue,
    pub border: ColorValue,
    pub input: ColorValue,
    pub ring: ColorValue,
    pub editor_surface: ColorValue,
    pub floating_surface: ColorValue,
    pub dialog_surface: ColorValue,
    pub panel_surface: ColorValue,
    pub floating_border: ColorValue,
    pub panel_border: ColorValue,
    pub menu_border: ColorValue,
    pub menu_separator: ColorValue,
    pub sidebar: ColorValue,
    pub sidebar_foreground: ColorValue,
    pub sidebar_primary: ColorValue,
    pub sidebar_primary_foreground: ColorValue,
    pub sidebar_accent: ColorValue,
    pub sidebar_accent_foreground: ColorValue,
    pub sidebar_border: ColorValue,
    pub sidebar_ring: ColorValue,
    pub worktree_sidebar: ColorValue,
    pub worktree_sidebar_foreground: ColorValue,
    pub worktree_sidebar_accent: ColorValue,
    pub worktree_sidebar_accent_foreground: ColorValue,
    pub worktree_sidebar_border: ColorValue,
    pub worktree_sidebar_section_divider: ColorValue,
    pub worktree_sidebar_ring: ColorValue,
    pub status_success: ColorValue,
    pub status_warning: ColorValue,
    pub status_warning_text: ColorValue,
    pub callout_note: ColorValue,
    pub callout_important: ColorValue,
    pub theme_accent_foreground: ColorValue,
    pub unread: ColorValue,
    pub unread_inverse: ColorValue,
    pub unread_bell: ColorValue,
    pub activity_bell_dot: ColorValue,
    pub agent_question: ColorValue,
    pub agent_working: ColorValue,
    pub agent_working_text: ColorValue,
    pub agent_question_text: ColorValue,
    pub ai_action_accent: ColorValue,
    pub workspace_status_done: ColorValue,
    pub workspace_status_review: ColorValue,
    pub workspace_status_progress: ColorValue,
    pub git_decoration_added: ColorValue,
    pub git_decoration_modified: ColorValue,
    pub git_decoration_deleted: ColorValue,
    pub git_decoration_renamed: ColorValue,
    pub git_decoration_untracked: ColorValue,
    pub git_decoration_copied: ColorValue,
    pub git_decoration_ignored: ColorValue,
    pub git_graph_ref: ColorValue,
    pub git_graph_remote_ref: ColorValue,
    pub git_graph_base_ref: ColorValue,
    pub git_graph_lane_1: ColorValue,
    pub git_graph_lane_2: ColorValue,
    pub git_graph_lane_3: ColorValue,
    pub git_graph_lane_4: ColorValue,
    pub git_graph_lane_5: ColorValue,
    pub split_divider: ColorValue,
    pub split_divider_hover: ColorValue,
    pub app_canvas: ColorValue,
    pub toolbar_field: ColorValue,
    pub strip_border: ColorValue,
    pub tab_active: ColorValue,
    pub annotation_highlight: ColorValue,
    pub markdown_search_match: ColorValue,
    pub markdown_search_match_active: ColorValue,
    pub brand_mark: ColorValue,
    pub brand_mark_foreground: ColorValue,
    pub discord_mention: ColorValue,
    pub discord_mention_foreground: ColorValue,
    pub media_scrim: ColorValue,
    pub media_canvas: ColorValue,
    pub media_canvas_foreground: ColorValue,
    pub media_surface: ColorValue,
    pub media_surface_hover: ColorValue,
    pub media_surface_border: ColorValue,
    pub media_paper: ColorValue,
    pub media_paper_foreground: ColorValue,
    pub media_paper_muted: ColorValue,
    pub media_paper_border: ColorValue,
    pub media_paper_hover: ColorValue,
    pub media_note: ColorValue,
    pub media_note_hover: ColorValue,
    pub media_note_foreground: ColorValue,
    pub media_note_edge: ColorValue,
    pub media_note_halo: ColorValue,
    pub media_note_ring: ColorValue,
    pub media_note_selected: ColorValue,
    pub notice_surface: ColorValue,
    pub notice_border: ColorValue,
    pub notice_description: ColorValue,
}

/// Complete design-token snapshot for one theme scheme.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ThemeTokens {
    pub scheme: ThemeScheme,
    pub colors: ThemeColors,
    pub spacing: SpacingTokens,
    pub radii: RadiusTokens,
    pub fonts: FontTokens,
    pub shadows: ShadowTokens,
}

impl ThemeTokens {
    #[must_use]
    pub const fn light() -> Self {
        generated::tokens::LIGHT_THEME
    }

    #[must_use]
    pub const fn dark() -> Self {
        generated::tokens::DARK_THEME
    }

    #[must_use]
    pub const fn for_scheme(scheme: ThemeScheme) -> Self {
        match scheme {
            ThemeScheme::Light => Self::light(),
            ThemeScheme::Dark => Self::dark(),
        }
    }

    /// Looks up a raw CSS custom property value from `main.css` for this scheme.
    /// Falls back from scheme-specific overrides to `:root`.
    #[must_use]
    pub fn raw_token(&self, name: &str) -> Option<&'static str> {
        let key = if name.starts_with("--") {
            name
        } else {
            return lookup_raw_prefixed(self.scheme, name);
        };
        lookup_raw(self.scheme, key)
    }
}

fn lookup_raw(scheme: ThemeScheme, name: &str) -> Option<&'static str> {
    let scheme_slice = match scheme {
        ThemeScheme::Light => generated::css_tokens::CSS_LIGHT_TOKENS,
        ThemeScheme::Dark => generated::css_tokens::CSS_DARK_TOKENS,
    };
    if let Some(entry) = scheme_slice.iter().find(|e| e.name == name) {
        return Some(entry.value);
    }
    if let Some(entry) = generated::css_tokens::CSS_ROOT_TOKENS
        .iter()
        .find(|e| e.name == name)
    {
        return Some(entry.value);
    }
    if let Some(entry) = generated::css_tokens::CSS_THEME_TOKENS
        .iter()
        .find(|e| e.name == name)
    {
        return Some(entry.value);
    }
    generated::css_tokens::CSS_THEME_INLINE_TOKENS
        .iter()
        .find(|e| e.name == name)
        .map(|e| e.value)
}

fn lookup_raw_prefixed(scheme: ThemeScheme, name: &str) -> Option<&'static str> {
    let prefixed = format!("--{name}");
    lookup_raw(scheme, &prefixed)
}

/// Numeric rules extracted from `docs/STYLEGUIDE.md`.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct StyleguideRules {
    pub sans_font_family: &'static str,
    pub elevation_levels: usize,
    pub body_font_px: f32,
    pub sidebar_row_font_px: f32,
    pub subtext_font_px: f32,
    pub category_label_font_px: f32,
    pub category_label_tracking_em: f32,
    pub settings_detail_font_px: f32,
    pub settings_heading_font_px: f32,
    pub settings_row_vertical_padding_px: f32,
    pub settings_row_min_height_px: f32,
    pub settings_select_height_px: f32,
    pub settings_content_max_width_px: f32,
    pub settings_min_side_gutter_px: f32,
    pub settings_group_side_inset_px: f32,
}
