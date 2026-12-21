//! Toast and ToastStack primitives using `--notice-surface`, `--notice-border`,
//! `--notice-description`, and `shadows.notice` from `orca-theme`.

use gpui::{AnyElement, FontWeight, IntoElement, ParentElement as _, Styled as _, div, px};

use crate::icons::{LucideIcon, icon_sm};
use crate::primitives::button::{Button, ButtonSize, ButtonVariant};
use crate::store::{ToastItem, ToastTone};
use crate::theme::OrcaTheme;

pub struct Toast<'a> {
    item: &'a ToastItem,
}

impl<'a> Toast<'a> {
    #[must_use]
    pub const fn new(item: &'a ToastItem) -> Self {
        Self { item }
    }

    #[must_use]
    pub fn build(self, theme: &OrcaTheme) -> AnyElement {
        let icon_pair = match self.item.tone {
            ToastTone::Neutral => (LucideIcon::Info, theme.muted_foreground()),
            ToastTone::Success => (LucideIcon::Check, theme.status_success()),
            ToastTone::Warning => (LucideIcon::AlertTriangle, theme.status_warning_text()),
            ToastTone::Destructive => (LucideIcon::AlertTriangle, theme.destructive()),
        };

        let mut card = div()
            .flex()
            .w(px(280.0))
            .flex_shrink_0()
            .items_start()
            .gap(px(10.0))
            .rounded(px(theme.radii().lg))
            .border_1()
            .border_color(theme.notice_border())
            .bg(theme.notice_surface())
            .p(px(12.0))
            .shadow(theme.notice_shadows());

        if self.item.over_modal {
            card = card.opacity(0.6);
        }

        let mut body = div()
            .flex()
            .flex_1()
            .flex_col()
            .gap(px(2.0))
            .min_w_0()
            .child(
                div()
                    .text_size(px(theme.styleguide.sidebar_row_font_px))
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(theme.foreground())
                    .child(self.item.title.clone()),
            );
        if let Some(desc) = &self.item.description {
            body = body.child(
                div()
                    .text_size(px(theme.styleguide.subtext_font_px))
                    .text_color(theme.notice_description())
                    .child(desc.clone()),
            );
        }
        if let Some(action) = &self.item.action_label {
            let is_back_out = matches!(action.as_ref(), "Cancel" | "Dismiss" | "Close" | "Discard");
            body = body.child(
                div().flex().pt(px(4.0)).child(
                    Button::new(format!("toast-act-{}", self.item.id), action.clone())
                        .variant(if is_back_out {
                            ButtonVariant::Ghost
                        } else {
                            ButtonVariant::Outline
                        })
                        .size(ButtonSize::Xs)
                        .build(theme),
                ),
            );
        }

        card.child(icon_sm(icon_pair.0, icon_pair.1))
            .child(body)
            .child(icon_sm(LucideIcon::X, theme.muted_foreground()))
            .into_any_element()
    }
}

pub struct ToastStack<'a> {
    items: &'a [ToastItem],
}

impl<'a> ToastStack<'a> {
    #[must_use]
    pub const fn new(items: &'a [ToastItem]) -> Self {
        Self { items }
    }

    #[must_use]
    pub fn build(self, theme: &OrcaTheme) -> AnyElement {
        let mut stack = div().flex().flex_col().gap(px(8.0));
        for item in self.items {
            stack = stack.child(Toast::new(item).build(theme));
        }
        stack.into_any_element()
    }
}
