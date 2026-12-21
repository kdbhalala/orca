//! Floating popover surface using `popover` + `floating_border` + `floating_shadows`.

use gpui::{
    AnyElement, FontWeight, IntoElement, ParentElement as _, SharedString, Styled as _, div, px,
};

use crate::theme::OrcaTheme;

pub struct Popover {
    title: Option<SharedString>,
    content: Vec<AnyElement>,
    width: f32,
}

impl Popover {
    #[must_use]
    pub const fn new() -> Self {
        Self {
            title: None,
            content: Vec::new(),
            width: 240.0,
        }
    }

    #[must_use]
    pub fn title(mut self, title: impl Into<SharedString>) -> Self {
        self.title = Some(title.into());
        self
    }

    #[must_use]
    pub const fn width(mut self, width: f32) -> Self {
        self.width = width;
        self
    }

    #[must_use]
    pub fn child(mut self, element: impl IntoElement) -> Self {
        self.content.push(element.into_any_element());
        self
    }

    #[must_use]
    pub fn build(self, theme: &OrcaTheme) -> AnyElement {
        let mut el = div()
            .flex()
            .flex_col()
            .w(px(self.width))
            .rounded(px(theme.radii().lg))
            .border_1()
            .border_color(theme.floating_border())
            .bg(theme.popover())
            .p(px(12.0))
            .gap(px(8.0))
            .text_color(theme.popover_foreground())
            .shadow(theme.floating_shadows());
        if let Some(title) = self.title {
            el = el.child(
                div()
                    .text_size(px(theme.styleguide.sidebar_row_font_px))
                    .font_weight(FontWeight::SEMIBOLD)
                    .child(title),
            );
        }
        el.children(self.content).into_any_element()
    }
}

impl Default for Popover {
    fn default() -> Self {
        Self::new()
    }
}
