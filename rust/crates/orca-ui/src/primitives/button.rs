//! Button primitive matching `src/renderer/src/components/ui/button.tsx`.

use gpui::{
    AnyElement, FontWeight, InteractiveElement as _, IntoElement, ParentElement as _, SharedString,
    Styled as _, div, px,
};

use crate::icons::{LucideIcon, icon};
use crate::theme::OrcaTheme;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum ButtonVariant {
    #[default]
    Default,
    Secondary,
    Outline,
    Ghost,
    GhostInset,
    Link,
    Destructive,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum ButtonSize {
    #[default]
    Default,
    Sm,
    Xs,
    Lg,
    Icon,
    IconSm,
    IconXs,
}

/// Monochrome button with the seven documented variants from T73 and `docs/STYLEGUIDE.md`.
pub struct Button {
    id: SharedString,
    label: Option<SharedString>,
    leading_icon: Option<LucideIcon>,
    trailing: Option<AnyElement>,
    variant: ButtonVariant,
    size: ButtonSize,
    disabled: bool,
    selected: bool,
}

impl Button {
    #[must_use]
    pub fn new(id: impl Into<SharedString>, label: impl Into<SharedString>) -> Self {
        Self {
            id: id.into(),
            label: Some(label.into()),
            leading_icon: None,
            trailing: None,
            variant: ButtonVariant::Default,
            size: ButtonSize::Default,
            disabled: false,
            selected: false,
        }
    }

    #[must_use]
    pub fn icon(id: impl Into<SharedString>, icon_kind: LucideIcon) -> Self {
        Self {
            id: id.into(),
            label: None,
            leading_icon: Some(icon_kind),
            trailing: None,
            variant: ButtonVariant::Ghost,
            size: ButtonSize::IconSm,
            disabled: false,
            selected: false,
        }
    }

    #[must_use]
    pub const fn variant(mut self, variant: ButtonVariant) -> Self {
        self.variant = variant;
        self
    }

    #[must_use]
    pub const fn size(mut self, size: ButtonSize) -> Self {
        self.size = size;
        self
    }

    #[must_use]
    pub const fn leading_icon(mut self, icon_kind: LucideIcon) -> Self {
        self.leading_icon = Some(icon_kind);
        self
    }

    #[must_use]
    pub fn trailing(mut self, element: impl IntoElement) -> Self {
        self.trailing = Some(element.into_any_element());
        self
    }

    #[must_use]
    pub const fn disabled(mut self, disabled: bool) -> Self {
        self.disabled = disabled;
        self
    }

    #[must_use]
    pub const fn selected(mut self, selected: bool) -> Self {
        self.selected = selected;
        self
    }

    #[must_use]
    pub fn build(self, theme: &OrcaTheme) -> AnyElement {
        let (height, pad_x, text_px, icon_px) = match self.size {
            ButtonSize::Default => (34.0, 12.0, theme.styleguide.body_font_px, 16.0),
            ButtonSize::Sm => (28.0, 10.0, theme.styleguide.sidebar_row_font_px, 14.0),
            ButtonSize::Xs => (24.0, 8.0, theme.fonts().xs2.px, 13.0),
            ButtonSize::Lg => (40.0, 18.0, theme.styleguide.body_font_px, 16.0),
            ButtonSize::Icon => (34.0, 0.0, theme.styleguide.body_font_px, 16.0),
            ButtonSize::IconSm => (28.0, 0.0, theme.styleguide.sidebar_row_font_px, 15.0),
            ButtonSize::IconXs => (22.0, 0.0, theme.fonts().xs2.px, 13.0),
        };
        let is_icon_only = matches!(
            self.size,
            ButtonSize::Icon | ButtonSize::IconSm | ButtonSize::IconXs
        );
        let (bg, fg, border) = match self.variant {
            ButtonVariant::Default => (theme.primary(), theme.primary_foreground(), None),
            ButtonVariant::Secondary => (theme.secondary(), theme.secondary_foreground(), None),
            ButtonVariant::Outline => (
                theme.input_surface(),
                theme.foreground(),
                Some(theme.border()),
            ),
            ButtonVariant::Ghost | ButtonVariant::GhostInset => (
                if self.selected {
                    theme.accent()
                } else {
                    gpui::transparent_black()
                },
                if self.selected {
                    theme.accent_foreground()
                } else {
                    theme.foreground()
                },
                None,
            ),
            ButtonVariant::Link => (gpui::transparent_black(), theme.primary(), None),
            ButtonVariant::Destructive => {
                (theme.destructive(), theme.destructive_foreground(), None)
            }
        };

        let mut el = div()
            .id(self.id)
            .flex()
            .flex_shrink_0()
            .items_center()
            .justify_center()
            .gap(px(6.0))
            .rounded(px(theme.radii().md))
            .text_size(px(text_px))
            .font_weight(FontWeight::MEDIUM)
            .text_color(fg)
            .bg(bg);

        if is_icon_only {
            el = el.size(px(height));
        } else if matches!(self.variant, ButtonVariant::Link) {
            el = el.h(px(height)).px(px(2.0)).underline();
        } else {
            el = el.h(px(height)).px(px(pad_x));
        }

        if let Some(border_color) = border {
            el = el.border_1().border_color(border_color);
        }
        if matches!(self.variant, ButtonVariant::GhostInset) && self.selected {
            el = el.border_2().border_color(theme.ring());
        }
        if self.disabled {
            el = el.opacity(0.5);
        } else {
            let hover_bg = match self.variant {
                ButtonVariant::Default => theme.primary().opacity(0.9),
                ButtonVariant::Secondary | ButtonVariant::Outline => theme.accent(),
                ButtonVariant::Ghost | ButtonVariant::GhostInset => theme.accent(),
                ButtonVariant::Link => gpui::transparent_black(),
                ButtonVariant::Destructive => theme.destructive().opacity(0.9),
            };
            el = el.cursor_pointer().hover(move |s| s.bg(hover_bg));
        }

        if let Some(kind) = self.leading_icon {
            el = el.child(icon(kind, px(icon_px), fg));
        }
        if let Some(label) = self.label {
            el = el.child(label);
        }
        if let Some(trailing) = self.trailing {
            el = el.child(trailing);
        }
        el.into_any_element()
    }
}
