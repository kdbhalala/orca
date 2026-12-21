//! DropdownMenu and ContextMenu primitives sharing menu surface styling.

use gpui::{
    AnyElement, FontWeight, IntoElement, ParentElement as _, SharedString, Styled as _, div, px,
};

use crate::icons::{LucideIcon, icon_sm};
use crate::primitives::shortcut::{ShortcutKeyCombo, ShortcutSize};
use crate::theme::OrcaTheme;

#[derive(Clone, Debug)]
pub enum MenuEntry {
    Item(MenuItem),
    Label(SharedString),
    Separator,
}

#[derive(Clone, Debug)]
pub struct MenuItem {
    pub label: SharedString,
    pub icon: Option<LucideIcon>,
    pub shortcut: Option<Vec<SharedString>>,
    pub destructive: bool,
    pub highlighted: bool,
    pub disabled: bool,
}

impl MenuItem {
    #[must_use]
    pub fn new(label: impl Into<SharedString>) -> Self {
        Self {
            label: label.into(),
            icon: None,
            shortcut: None,
            destructive: false,
            highlighted: false,
            disabled: false,
        }
    }

    #[must_use]
    pub const fn icon(mut self, icon_kind: LucideIcon) -> Self {
        self.icon = Some(icon_kind);
        self
    }

    #[must_use]
    pub fn shortcut(mut self, keys: impl IntoIterator<Item = impl Into<SharedString>>) -> Self {
        self.shortcut = Some(keys.into_iter().map(Into::into).collect());
        self
    }

    #[must_use]
    pub const fn destructive(mut self, destructive: bool) -> Self {
        self.destructive = destructive;
        self
    }

    #[must_use]
    pub const fn highlighted(mut self, highlighted: bool) -> Self {
        self.highlighted = highlighted;
        self
    }
}

pub struct DropdownMenu {
    entries: Vec<MenuEntry>,
    width: f32,
}

impl DropdownMenu {
    #[must_use]
    pub const fn new() -> Self {
        Self {
            entries: Vec::new(),
            width: 220.0,
        }
    }

    #[must_use]
    pub const fn width(mut self, width: f32) -> Self {
        self.width = width;
        self
    }

    #[must_use]
    pub fn item(mut self, item: MenuItem) -> Self {
        self.entries.push(MenuEntry::Item(item));
        self
    }

    #[must_use]
    pub fn label(mut self, label: impl Into<SharedString>) -> Self {
        self.entries.push(MenuEntry::Label(label.into()));
        self
    }

    #[must_use]
    pub fn separator(mut self) -> Self {
        self.entries.push(MenuEntry::Separator);
        self
    }

    #[must_use]
    pub fn build(self, theme: &OrcaTheme) -> AnyElement {
        render_menu_surface(self.entries, self.width, theme)
    }
}

impl Default for DropdownMenu {
    fn default() -> Self {
        Self::new()
    }
}

pub struct ContextMenu {
    entries: Vec<MenuEntry>,
    width: f32,
}

impl ContextMenu {
    #[must_use]
    pub const fn new() -> Self {
        Self {
            entries: Vec::new(),
            width: 210.0,
        }
    }

    #[must_use]
    pub fn item(mut self, item: MenuItem) -> Self {
        self.entries.push(MenuEntry::Item(item));
        self
    }

    #[must_use]
    pub fn label(mut self, label: impl Into<SharedString>) -> Self {
        self.entries.push(MenuEntry::Label(label.into()));
        self
    }

    #[must_use]
    pub fn separator(mut self) -> Self {
        self.entries.push(MenuEntry::Separator);
        self
    }

    #[must_use]
    pub fn build(self, theme: &OrcaTheme) -> AnyElement {
        render_menu_surface(self.entries, self.width, theme)
    }
}

impl Default for ContextMenu {
    fn default() -> Self {
        Self::new()
    }
}

fn render_menu_surface(entries: Vec<MenuEntry>, width: f32, theme: &OrcaTheme) -> AnyElement {
    let mut panel = div()
        .flex()
        .flex_col()
        .w(px(width))
        .rounded(px(theme.radii().md))
        .border_1()
        .border_color(theme.menu_border())
        .bg(theme.popover())
        .p(px(4.0))
        .gap(px(1.0))
        .shadow(theme.floating_shadows());

    for entry in entries {
        match entry {
            MenuEntry::Label(text) => {
                panel = panel.child(
                    div()
                        .px(px(8.0))
                        .py(px(4.0))
                        .text_size(px(theme.styleguide.category_label_font_px))
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(theme.muted_foreground())
                        .child(text.to_uppercase()),
                );
            }
            MenuEntry::Separator => {
                panel = panel.child(
                    div()
                        .my(px(3.0))
                        .mx(px(4.0))
                        .h(px(1.0))
                        .bg(theme.menu_separator()),
                );
            }
            MenuEntry::Item(item) => {
                let fg = if item.destructive {
                    theme.destructive()
                } else {
                    theme.popover_foreground()
                };
                let mut row = div()
                    .flex()
                    .w_full()
                    .h(px(28.0))
                    .items_center()
                    .justify_between()
                    .gap(px(8.0))
                    .rounded(px(theme.radii().sm))
                    .px(px(8.0))
                    .text_size(px(theme.styleguide.sidebar_row_font_px))
                    .text_color(fg);
                if item.highlighted {
                    row = row.bg(theme.palette_selected_surface());
                }
                if item.disabled {
                    row = row.opacity(0.5);
                }
                let mut left = div().flex().items_center().gap(px(8.0)).min_w_0();
                if let Some(kind) = item.icon {
                    left = left.child(icon_sm(kind, fg));
                }
                left = left.child(div().truncate().child(item.label));
                row = row.child(left);
                if let Some(keys) = item.shortcut {
                    row = row.child(
                        ShortcutKeyCombo::new(keys)
                            .size(ShortcutSize::Compact)
                            .build(theme),
                    );
                }
                panel = panel.child(row);
            }
        }
    }

    panel.into_any_element()
}
