//! Select trigger and menu list primitive.

use gpui::{
    AnyElement, FontWeight, IntoElement, ParentElement as _, SharedString, Styled as _, div, px,
};

use crate::icons::{LucideIcon, icon_sm};
use crate::theme::OrcaTheme;

#[derive(Clone, Debug)]
pub struct SelectOption {
    pub value: SharedString,
    pub label: SharedString,
    pub selected: bool,
}

impl SelectOption {
    #[must_use]
    pub fn new(
        value: impl Into<SharedString>,
        label: impl Into<SharedString>,
        selected: bool,
    ) -> Self {
        Self {
            value: value.into(),
            label: label.into(),
            selected,
        }
    }
}

pub struct Select {
    selected_label: SharedString,
    options: Vec<SelectOption>,
    open: bool,
    compact: bool,
}

impl Select {
    #[must_use]
    pub fn new(selected_label: impl Into<SharedString>) -> Self {
        Self {
            selected_label: selected_label.into(),
            options: Vec::new(),
            open: false,
            compact: false,
        }
    }

    #[must_use]
    pub fn options(mut self, options: impl IntoIterator<Item = SelectOption>) -> Self {
        self.options = options.into_iter().collect();
        self
    }

    #[must_use]
    pub const fn open(mut self, open: bool) -> Self {
        self.open = open;
        self
    }

    /// Uses Settings density height (`28px` per `docs/STYLEGUIDE.md`).
    #[must_use]
    pub const fn compact(mut self, compact: bool) -> Self {
        self.compact = compact;
        self
    }

    #[must_use]
    pub fn build(self, theme: &OrcaTheme) -> AnyElement {
        let height = if self.compact {
            theme.styleguide.settings_select_height_px
        } else {
            34.0
        };
        let trigger = div()
            .flex()
            .w_full()
            .h(px(height))
            .items_center()
            .justify_between()
            .gap(px(8.0))
            .rounded(px(theme.radii().md))
            .border_1()
            .border_color(theme.input_border())
            .bg(theme.input_surface())
            .px(px(10.0))
            .text_size(px(theme.styleguide.sidebar_row_font_px))
            .text_color(theme.foreground())
            .child(div().truncate().child(self.selected_label))
            .child(icon_sm(LucideIcon::ChevronDown, theme.muted_foreground()));

        if !self.open {
            return trigger.into_any_element();
        }

        let mut list = div()
            .flex()
            .flex_col()
            .w_full()
            .mt(px(4.0))
            .rounded(px(theme.radii().md))
            .border_1()
            .border_color(theme.floating_border())
            .bg(theme.popover())
            .p(px(4.0))
            .gap(px(1.0))
            .shadow(theme.floating_shadows());

        for opt in self.options {
            let mut row = div()
                .flex()
                .w_full()
                .h(px(28.0))
                .items_center()
                .justify_between()
                .rounded(px(theme.radii().sm))
                .px(px(8.0))
                .text_size(px(theme.styleguide.sidebar_row_font_px))
                .text_color(theme.popover_foreground());
            if opt.selected {
                row = row
                    .bg(theme.palette_selected_surface())
                    .font_weight(FontWeight::MEDIUM)
                    .child(opt.label)
                    .child(icon_sm(LucideIcon::Check, theme.popover_foreground()));
            } else {
                row = row.child(opt.label);
            }
            list = list.child(row);
        }

        div()
            .flex()
            .flex_col()
            .w_full()
            .child(trigger)
            .child(list)
            .into_any_element()
    }
}
