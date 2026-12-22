//! SettingsGroup primitive enforcing `docs/STYLEGUIDE.md` Settings density rules:
//! 720px max column, 20px side inset, rules between rows, 44px min row height,
//! title outside the card, and leading fold arrows.

use gpui::{
    AnyElement, FontWeight, IntoElement, ParentElement as _, SharedString, Styled as _, div, px,
};

use crate::icons::{LucideIcon, icon_sm};
use crate::theme::OrcaTheme;

pub struct SettingsRow {
    label: SharedString,
    description: Option<SharedString>,
    control: AnyElement,
}

impl SettingsRow {
    #[must_use]
    pub fn new(label: impl Into<SharedString>, control: impl IntoElement) -> Self {
        Self {
            label: label.into(),
            description: None,
            control: control.into_any_element(),
        }
    }

    #[must_use]
    pub fn description(mut self, description: impl Into<SharedString>) -> Self {
        self.description = Some(description.into());
        self
    }
}

pub struct SettingsGroup {
    title: Option<SharedString>,
    description: Option<SharedString>,
    collapsible: bool,
    collapsed: bool,
    rows: Vec<SettingsRow>,
}

impl SettingsGroup {
    #[must_use]
    pub const fn new() -> Self {
        Self {
            title: None,
            description: None,
            collapsible: false,
            collapsed: false,
            rows: Vec::new(),
        }
    }

    #[must_use]
    pub fn title(mut self, title: impl Into<SharedString>) -> Self {
        self.title = Some(title.into());
        self
    }

    #[must_use]
    pub fn description(mut self, description: impl Into<SharedString>) -> Self {
        self.description = Some(description.into());
        self
    }

    #[must_use]
    pub const fn collapsible(mut self, collapsible: bool, collapsed: bool) -> Self {
        self.collapsible = collapsible;
        self.collapsed = collapsed;
        self
    }

    #[must_use]
    pub fn row(mut self, row: SettingsRow) -> Self {
        self.rows.push(row);
        self
    }

    #[must_use]
    pub fn build(self, theme: &OrcaTheme) -> AnyElement {
        let sg = theme.styleguide;
        let mut root = div()
            .flex()
            .flex_col()
            .w_full()
            .max_w(px(sg.settings_content_max_width_px))
            .gap(px(8.0));

        if let Some(title) = self.title {
            let mut header = div().flex().flex_col().gap(px(2.0));
            let mut title_row = div().flex().items_center().gap(px(6.0));
            // Per STYLEGUIDE.md: fold arrows lead section headings in one column.
            if self.collapsible {
                let chevron = if self.collapsed {
                    LucideIcon::ChevronRight
                } else {
                    LucideIcon::ChevronDown
                };
                title_row = title_row.child(icon_sm(chevron, theme.muted_foreground()));
            }
            title_row = title_row.child(
                div()
                    .text_size(px(sg.settings_heading_font_px))
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(theme.foreground())
                    .child(title),
            );
            header = header.child(title_row);
            if let Some(desc) = self.description {
                header = header.child(
                    div()
                        .text_size(px(sg.settings_detail_font_px))
                        .text_color(theme.muted_foreground())
                        .child(desc),
                );
            }
            root = root.child(header);
        }

        if self.collapsed {
            return root.into_any_element();
        }

        let mut card = div()
            .flex()
            .flex_col()
            .w_full()
            .rounded(px(theme.radii().xl))
            .border_1()
            .border_color(theme.border())
            .bg(theme.card())
            .overflow_hidden();

        for (idx, row) in self.rows.into_iter().enumerate() {
            let mut row_el = div()
                .flex()
                .w_full()
                .min_h(px(sg.settings_row_min_height_px))
                .items_center()
                .justify_between()
                .gap(px(16.0))
                .px(px(sg.settings_group_side_inset_px))
                .py(px(sg.settings_row_vertical_padding_px));
            if idx > 0 {
                row_el = row_el.border_t_1().border_color(theme.border());
            }
            let mut labels = div()
                .flex()
                .flex_1()
                .flex_col()
                .gap(px(2.0))
                .min_w_0()
                .child(
                    div()
                        .text_size(px(sg.body_font_px))
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(theme.card_foreground())
                        .child(row.label),
                );
            if let Some(desc) = row.description {
                labels = labels.child(
                    div()
                        .text_size(px(sg.settings_detail_font_px))
                        .text_color(theme.muted_foreground())
                        .child(desc),
                );
            }
            row_el = row_el.child(labels).child(row.control);
            card = card.child(row_el);
        }

        root.child(card).into_any_element()
    }
}

impl Default for SettingsGroup {
    fn default() -> Self {
        Self::new()
    }
}
