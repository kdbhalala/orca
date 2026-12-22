//! Input field primitive matching `src/renderer/src/components/ui/input.tsx`.

use gpui::prelude::FluentBuilder as _;
use gpui::{AnyElement, IntoElement, ParentElement as _, SharedString, Styled as _, div, px};

use crate::icons::{LucideIcon, icon};
use crate::theme::OrcaTheme;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum InputDensity {
    #[default]
    Default,
    Compact,
}

pub struct Input {
    value: SharedString,
    placeholder: SharedString,
    leading_icon: Option<LucideIcon>,
    trailing: Option<AnyElement>,
    density: InputDensity,
    invalid: bool,
    focused: bool,
    disabled: bool,
    code: bool,
    multiline: bool,
}

impl Input {
    #[must_use]
    pub fn new(placeholder: impl Into<SharedString>) -> Self {
        Self {
            value: SharedString::default(),
            placeholder: placeholder.into(),
            leading_icon: None,
            trailing: None,
            density: InputDensity::Default,
            invalid: false,
            focused: false,
            disabled: false,
            code: false,
            multiline: false,
        }
    }

    #[must_use]
    pub fn value(mut self, value: impl Into<SharedString>) -> Self {
        self.value = value.into();
        self
    }

    #[must_use]
    pub const fn leading_icon(mut self, icon_kind: LucideIcon) -> Self {
        self.leading_icon = Some(icon_kind);
        self
    }

    #[must_use]
    pub fn trailing(mut self, el: impl IntoElement) -> Self {
        self.trailing = Some(el.into_any_element());
        self
    }

    #[must_use]
    pub const fn density(mut self, density: InputDensity) -> Self {
        self.density = density;
        self
    }

    #[must_use]
    pub const fn invalid(mut self, invalid: bool) -> Self {
        self.invalid = invalid;
        self
    }

    #[must_use]
    pub const fn focused(mut self, focused: bool) -> Self {
        self.focused = focused;
        self
    }

    #[must_use]
    pub const fn disabled(mut self, disabled: bool) -> Self {
        self.disabled = disabled;
        self
    }

    #[must_use]
    pub const fn code(mut self, code: bool) -> Self {
        self.code = code;
        self
    }

    /// Grows with its line breaks and wraps instead of truncating.
    #[must_use]
    pub const fn multiline(mut self, multiline: bool) -> Self {
        self.multiline = multiline;
        self
    }

    #[must_use]
    pub fn build(self, theme: &OrcaTheme) -> AnyElement {
        let (height, pad_x, text_px) = match self.density {
            InputDensity::Default => (34.0, 10.0, theme.styleguide.body_font_px),
            InputDensity::Compact => (28.0, 8.0, theme.styleguide.subtext_font_px),
        };
        let border_color = if self.invalid {
            theme.destructive()
        } else if self.focused {
            theme.ring()
        } else {
            theme.input_border()
        };
        let is_empty = self.value.is_empty();
        let display_text = if is_empty {
            self.placeholder
        } else {
            self.value
        };
        let text_color = if is_empty {
            theme.muted_foreground()
        } else {
            theme.foreground()
        };

        let mut el = div()
            .flex()
            .w_full()
            .map(|el| {
                if self.multiline {
                    el.min_h(px(height * 2.0)).items_start().py(px(6.0))
                } else {
                    el.h(px(height)).items_center()
                }
            })
            .gap(px(8.0))
            .px(px(pad_x))
            .rounded(px(theme.radii().md))
            .border_1()
            .border_color(border_color)
            .bg(theme.input_surface())
            .text_size(px(if self.code {
                theme.fonts().chat_code.px
            } else {
                text_px
            }))
            .text_color(text_color);

        if self.disabled {
            el = el.opacity(0.5);
        }
        if let Some(kind) = self.leading_icon {
            el = el.child(icon(kind, px(14.0), theme.muted_foreground()));
        }
        el = el.child(
            div()
                .flex_1()
                .min_w_0()
                .when(!self.multiline, |el| el.truncate())
                .child(display_text),
        );
        if let Some(trailing) = self.trailing {
            el = el.child(trailing);
        }
        el.into_any_element()
    }
}
