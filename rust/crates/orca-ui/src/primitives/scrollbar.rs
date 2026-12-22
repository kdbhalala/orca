//! Visual scrollbar primitive matching the three documented tracks in `docs/STYLEGUIDE.md`.

use gpui::{AnyElement, IntoElement, ParentElement as _, Styled as _, div, px};

use crate::theme::OrcaTheme;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum ScrollbarVariant {
    #[default]
    Sleek,
    Editor,
    WorktreeSidebar,
}

pub struct Scrollbar {
    variant: ScrollbarVariant,
    thumb_ratio: f32,
    thumb_offset: f32,
    track_height: f32,
}

impl Scrollbar {
    #[must_use]
    pub const fn new(variant: ScrollbarVariant) -> Self {
        Self {
            variant,
            thumb_ratio: 0.35,
            thumb_offset: 0.15,
            track_height: 120.0,
        }
    }

    #[must_use]
    pub const fn thumb(mut self, offset: f32, ratio: f32) -> Self {
        self.thumb_offset = offset.clamp(0.0, 1.0);
        self.thumb_ratio = ratio.clamp(0.08, 1.0);
        self
    }

    #[must_use]
    pub const fn height(mut self, track_height: f32) -> Self {
        self.track_height = track_height;
        self
    }

    #[must_use]
    pub fn build(self, theme: &OrcaTheme) -> AnyElement {
        let (lane_w, thumb_w, pad_x, track_bg, thumb_bg) = match self.variant {
            ScrollbarVariant::Sleek => (
                6.0,
                4.0,
                1.0,
                gpui::transparent_black(),
                theme.muted_foreground().opacity(0.35),
            ),
            ScrollbarVariant::Editor => (
                10.0,
                6.0,
                2.0,
                theme.editor_surface(),
                theme.muted_foreground().opacity(0.45),
            ),
            ScrollbarVariant::WorktreeSidebar => (
                8.0,
                5.0,
                1.5,
                theme.shell_frame(),
                theme.muted_foreground().opacity(0.4),
            ),
        };
        let thumb_h = (self.track_height * self.thumb_ratio).max(20.0);
        let max_top = (self.track_height - thumb_h).max(0.0);
        let top = max_top * self.thumb_offset;

        div()
            .flex()
            .flex_col()
            .w(px(lane_w))
            .h(px(self.track_height))
            .px(px(pad_x))
            .pt(px(top))
            .bg(track_bg)
            .child(
                div()
                    .w(px(thumb_w))
                    .h(px(thumb_h))
                    .rounded(px(999.0))
                    .bg(thumb_bg),
            )
            .into_any_element()
    }
}
