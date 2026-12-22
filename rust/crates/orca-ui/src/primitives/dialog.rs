//! Dialog and SecuritySurface primitives.
//! Trust, consent, and provenance UI must use `DialogSurface::Security` / `SecuritySurface`
//! so plugin themes cannot restyle them.

use gpui::{
    AnyElement, FontWeight, IntoElement, ParentElement as _, SharedString, Styled as _, div, px,
};

use crate::icons::{LucideIcon, icon_sm};
use crate::primitives::button::{Button, ButtonSize, ButtonVariant};
use crate::theme::OrcaTheme;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum DialogSurface {
    #[default]
    Default,
    Security,
}

/// Standalone security surface for trust decisions outside a dialog.
pub struct SecuritySurface {
    title: SharedString,
    description: SharedString,
    children: Vec<AnyElement>,
}

impl SecuritySurface {
    #[must_use]
    pub fn new(title: impl Into<SharedString>, description: impl Into<SharedString>) -> Self {
        Self {
            title: title.into(),
            description: description.into(),
            children: Vec::new(),
        }
    }

    #[must_use]
    pub fn child(mut self, element: impl IntoElement) -> Self {
        self.children.push(element.into_any_element());
        self
    }

    #[must_use]
    pub fn build(self, theme: &OrcaTheme) -> AnyElement {
        let sec = &theme.security;
        div()
            .flex()
            .flex_col()
            .w_full()
            .rounded(px(theme.radii().lg))
            .border_1()
            .border_color(sec.border)
            .bg(sec.card)
            .p(px(14.0))
            .gap(px(8.0))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(8.0))
                    .child(icon_sm(LucideIcon::Shield, sec.foreground))
                    .child(
                        div()
                            .text_size(px(theme.styleguide.body_font_px))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(sec.card_foreground)
                            .child(self.title),
                    ),
            )
            .child(
                div()
                    .text_size(px(theme.styleguide.subtext_font_px))
                    .text_color(sec.muted_foreground)
                    .child(self.description),
            )
            .children(self.children)
            .into_any_element()
    }
}

pub struct Dialog {
    title: SharedString,
    description: Option<SharedString>,
    surface: DialogSurface,
    primary_label: Option<SharedString>,
    custom_footer: Option<AnyElement>,
    cancel_label: SharedString,
    destructive_action: bool,
    width: f32,
    body: Vec<AnyElement>,
}

impl Dialog {
    #[must_use]
    pub fn new(title: impl Into<SharedString>) -> Self {
        Self {
            title: title.into(),
            description: None,
            surface: DialogSurface::Default,
            primary_label: None,
            custom_footer: None,
            cancel_label: "Cancel".into(),
            destructive_action: false,
            width: 380.0,
            body: Vec::new(),
        }
    }

    #[must_use]
    pub fn description(mut self, description: impl Into<SharedString>) -> Self {
        self.description = Some(description.into());
        self
    }

    #[must_use]
    pub const fn surface(mut self, surface: DialogSurface) -> Self {
        self.surface = surface;
        self
    }

    #[must_use]
    pub fn footer(mut self, footer: impl IntoElement) -> Self {
        self.custom_footer = Some(footer.into_any_element());
        self
    }
    #[must_use]
    pub fn primary_action(mut self, label: impl Into<SharedString>) -> Self {
        self.primary_label = Some(label.into());
        self
    }

    #[must_use]
    pub const fn destructive_action(mut self, destructive: bool) -> Self {
        self.destructive_action = destructive;
        self
    }

    #[must_use]
    pub const fn width(mut self, width: f32) -> Self {
        self.width = width;
        self
    }

    #[must_use]
    pub fn child(mut self, element: impl IntoElement) -> Self {
        self.body.push(element.into_any_element());
        self
    }

    #[must_use]
    pub fn build(self, theme: &OrcaTheme) -> AnyElement {
        let (surface_bg, border, title_fg, muted_fg) = match self.surface {
            DialogSurface::Default => (
                theme.dialog_surface(),
                theme.floating_border(),
                theme.foreground(),
                theme.muted_foreground(),
            ),
            DialogSurface::Security => (
                theme.security.dialog_surface,
                theme.security.border,
                theme.security.foreground,
                theme.security.muted_foreground,
            ),
        };

        let mut card = div()
            .flex()
            .flex_col()
            .w(px(self.width))
            .rounded(px(theme.radii().xl))
            .border_1()
            .border_color(border)
            .bg(gpui::Hsla {
                a: 1.,
                ..surface_bg
            })
            .p(px(18.0))
            .gap(px(12.0))
            .shadow(theme.floating_shadows());

        let mut header = div().flex().flex_col().gap(px(4.0));
        let mut title_row = div().flex().items_center().justify_between().gap(px(8.0));
        let mut title_left = div().flex().items_center().gap(px(8.0));
        if matches!(self.surface, DialogSurface::Security) {
            title_left = title_left.child(icon_sm(LucideIcon::Shield, title_fg));
        }
        title_left = title_left.child(
            div()
                .text_size(px(theme.styleguide.settings_heading_font_px))
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(title_fg)
                .child(self.title),
        );
        title_row = title_row.child(title_left);
        if self.custom_footer.is_none() {
            title_row = title_row.child(icon_sm(LucideIcon::X, muted_fg));
        }
        header = header.child(title_row);
        if let Some(desc) = self.description {
            header = header.child(
                div()
                    .text_size(px(theme.styleguide.subtext_font_px))
                    .text_color(muted_fg)
                    .child(desc),
            );
        }
        card = card.child(header).children(self.body);

        if let Some(footer) = self.custom_footer {
            return card.child(footer).into_any_element();
        }
        // Per STYLEGUIDE.md: Cancel stays quiet (ghost, no color, no shortcut chip).
        let mut footer = div()
            .flex()
            .items_center()
            .justify_end()
            .gap(px(8.0))
            .pt(px(4.0))
            .child(
                Button::new("dialog-cancel", self.cancel_label)
                    .variant(ButtonVariant::Ghost)
                    .size(ButtonSize::Sm)
                    .build(theme),
            );

        if let Some(primary) = self.primary_label {
            let variant = if self.destructive_action {
                ButtonVariant::Destructive
            } else {
                ButtonVariant::Default
            };
            footer = footer.child(
                Button::new("dialog-primary", primary)
                    .variant(variant)
                    .size(ButtonSize::Sm)
                    .build(theme),
            );
        }

        card.child(footer).into_any_element()
    }
}
