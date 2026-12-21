//! Tooltip primitive naming icon-only controls (`side="top"`, `sideOffset=4`).

use gpui::{
    AnyElement, FontWeight, IntoElement, ParentElement as _, SharedString, Styled as _, div, px,
};

use crate::primitives::shortcut::{ShortcutKeyCombo, ShortcutSize};
use crate::theme::OrcaTheme;

pub struct Tooltip {
    label: SharedString,
    shortcut: Option<Vec<SharedString>>,
}

impl Tooltip {
    #[must_use]
    pub fn new(label: impl Into<SharedString>) -> Self {
        Self {
            label: label.into(),
            shortcut: None,
        }
    }

    #[must_use]
    pub fn shortcut(mut self, keys: impl IntoIterator<Item = impl Into<SharedString>>) -> Self {
        self.shortcut = Some(keys.into_iter().map(Into::into).collect());
        self
    }

    #[must_use]
    pub fn build(self, theme: &OrcaTheme) -> AnyElement {
        let mut el = div()
            .flex()
            .flex_shrink_0()
            .items_center()
            .gap(px(6.0))
            .rounded(px(theme.radii().sm))
            .bg(theme.primary())
            .px(px(8.0))
            .py(px(4.0))
            .text_size(px(theme.fonts().xs2.px))
            .font_weight(FontWeight::MEDIUM)
            .text_color(theme.primary_foreground())
            .shadow(theme.floating_shadows())
            .child(self.label);
        if let Some(keys) = self.shortcut {
            el = el.child(
                ShortcutKeyCombo::new(keys)
                    .size(ShortcutSize::Compact)
                    .build(theme),
            );
        }
        el.into_any_element()
    }
}
