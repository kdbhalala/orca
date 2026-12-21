//! Badge primitive matching `src/renderer/src/components/ui/badge.tsx`.

use gpui::{
    AnyElement, FontWeight, IntoElement, ParentElement as _, SharedString, Styled as _, div, px,
};

use crate::theme::OrcaTheme;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum BadgeVariant {
    #[default]
    Default,
    Secondary,
    Outline,
    Destructive,
    Success,
    Warning,
    CompactOutline,
    CompactMuted,
    HostContext,
}

pub struct Badge {
    label: SharedString,
    variant: BadgeVariant,
}

impl Badge {
    #[must_use]
    pub fn new(label: impl Into<SharedString>) -> Self {
        Self {
            label: label.into(),
            variant: BadgeVariant::Default,
        }
    }

    #[must_use]
    pub const fn variant(mut self, variant: BadgeVariant) -> Self {
        self.variant = variant;
        self
    }

    #[must_use]
    pub fn build(self, theme: &OrcaTheme) -> AnyElement {
        let (bg, fg, border, radius, font_px, pad_x, pad_y) = match self.variant {
            BadgeVariant::Default => (
                theme.primary(),
                theme.primary_foreground(),
                None,
                999.0,
                theme.styleguide.subtext_font_px,
                8.0,
                2.0,
            ),
            BadgeVariant::Secondary => (
                theme.secondary(),
                theme.secondary_foreground(),
                None,
                999.0,
                theme.styleguide.subtext_font_px,
                8.0,
                2.0,
            ),
            BadgeVariant::Outline => (
                gpui::transparent_black(),
                theme.foreground(),
                Some(theme.border()),
                999.0,
                theme.styleguide.subtext_font_px,
                8.0,
                2.0,
            ),
            BadgeVariant::Destructive => (
                theme.destructive(),
                theme.destructive_foreground(),
                None,
                999.0,
                theme.styleguide.subtext_font_px,
                8.0,
                2.0,
            ),
            BadgeVariant::Success => (
                theme.status_success_background(),
                theme.status_success(),
                Some(theme.status_success_border()),
                999.0,
                theme.styleguide.subtext_font_px,
                8.0,
                2.0,
            ),
            BadgeVariant::Warning => (
                theme.status_warning_background(),
                theme.status_warning_text(),
                Some(theme.status_warning_border()),
                999.0,
                theme.styleguide.subtext_font_px,
                8.0,
                2.0,
            ),
            BadgeVariant::CompactOutline => (
                gpui::transparent_black(),
                theme.foreground(),
                Some(theme.border()),
                999.0,
                theme.fonts().xs2.px,
                7.0,
                1.0,
            ),
            BadgeVariant::CompactMuted => (
                gpui::transparent_black(),
                theme.muted_foreground(),
                Some(theme.border()),
                999.0,
                theme.fonts().xs2.px,
                7.0,
                1.0,
            ),
            BadgeVariant::HostContext => (
                theme.accent(),
                theme.muted_foreground(),
                Some(theme.border()),
                theme.radii().sm,
                theme.fonts().xs3.px,
                6.0,
                1.0,
            ),
        };

        let mut el = div()
            .flex()
            .flex_shrink_0()
            .items_center()
            .justify_center()
            .rounded(px(radius))
            .bg(bg)
            .text_color(fg)
            .text_size(px(font_px))
            .font_weight(FontWeight::MEDIUM)
            .px(px(pad_x))
            .py(px(pad_y))
            .child(self.label);
        if let Some(b) = border {
            el = el.border_1().border_color(b);
        }
        el.into_any_element()
    }
}
