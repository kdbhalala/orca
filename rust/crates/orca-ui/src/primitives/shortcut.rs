//! Keyboard shortcut chips matching `src/renderer/src/components/ui/ShortcutKeyCombo.tsx`.

use gpui::{
    AnyElement, FontWeight, IntoElement, ParentElement as _, SharedString, Styled as _, div, px,
};

use crate::platform::PlatformKind;
use crate::theme::OrcaTheme;
use orca_keymap::{Platform, format_keybinding};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum ShortcutSize {
    #[default]
    Default,
    Compact,
}

pub struct ShortcutKeyCombo {
    keys: Vec<SharedString>,
    platform: PlatformKind,
    size: ShortcutSize,
    double_tap: bool,
}

impl ShortcutKeyCombo {
    #[must_use]
    pub fn new(keys: impl IntoIterator<Item = impl Into<SharedString>>) -> Self {
        Self {
            keys: keys.into_iter().map(Into::into).collect(),
            platform: PlatformKind::current(),
            size: ShortcutSize::Default,
            double_tap: false,
        }
    }

    /// Build shortcut chips directly from an Orca keybinding string (e.g. `"Mod+Shift+P"`).
    #[must_use]
    pub fn from_binding(binding: &str, platform: PlatformKind) -> Self {
        let km_platform = match platform {
            PlatformKind::MacOs => Platform::Darwin,
            PlatformKind::Linux => Platform::Linux,
            PlatformKind::Windows => Platform::Win32,
        };
        let keys: Vec<SharedString> = format_keybinding(binding, km_platform)
            .into_iter()
            .map(Into::into)
            .collect();
        let double_tap = orca_keymap::is_double_tap_binding(binding);
        Self {
            keys,
            platform,
            size: ShortcutSize::Default,
            double_tap,
        }
    }

    #[must_use]
    pub const fn platform(mut self, platform: PlatformKind) -> Self {
        self.platform = platform;
        self
    }

    #[must_use]
    pub const fn size(mut self, size: ShortcutSize) -> Self {
        self.size = size;
        self
    }

    #[must_use]
    pub const fn double_tap(mut self, double_tap: bool) -> Self {
        self.double_tap = double_tap;
        self
    }

    #[must_use]
    pub fn build(self, theme: &OrcaTheme) -> AnyElement {
        let mut row = div().flex().flex_shrink_0().items_center().gap(px(3.0));
        let (min_w, pad_x, pad_y, font_px) = match self.size {
            ShortcutSize::Default => (22.0, 6.0, 2.0, theme.styleguide.subtext_font_px),
            ShortcutSize::Compact => (16.0, 4.0, 0.0, theme.fonts().xs2.px),
        };
        let show_plus = !self.platform.uses_compact_shortcut_glyphs() && !self.double_tap;
        let last_idx = self.keys.len().saturating_sub(1);
        for (idx, key) in self.keys.into_iter().enumerate() {
            row = row.child(
                div()
                    .flex()
                    .min_w(px(min_w))
                    .items_center()
                    .justify_center()
                    .rounded(px(theme.radii().sm))
                    .border_1()
                    .border_color(theme.border())
                    .bg(theme.secondary())
                    .px(px(pad_x))
                    .py(px(pad_y))
                    .text_size(px(font_px))
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(theme.muted_foreground())
                    .child(key),
            );
            if show_plus && idx < last_idx {
                row = row.child(
                    div()
                        .text_size(px(font_px))
                        .text_color(theme.muted_foreground())
                        .child("+"),
                );
            }
        }
        row.into_any_element()
    }
}
