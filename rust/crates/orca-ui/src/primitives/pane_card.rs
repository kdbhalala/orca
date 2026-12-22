//! PaneCard primitive matching `docs/STYLEGUIDE.md` pane card rules.
//! Every unzoomed workspace pane renders inside one square hairline card with a quiet
//! borderless sans header (`--pane-card-header-height`, `text-2xs`, font-medium).

use gpui::{
    AnyElement, FontWeight, IntoElement, ParentElement as _, SharedString, Styled as _, div, px,
};

use crate::icons::{LucideIcon, icon};
use crate::theme::OrcaTheme;

/// Allows terminal/chat panes to keep header polarity matching their own surface.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum PaneSurfacePolarity {
    #[default]
    FollowApp,
    Editor,
}

pub struct PaneCard {
    title: SharedString,
    subtitle: Option<SharedString>,
    leading_icon: Option<LucideIcon>,
    focused: bool,
    flush_edges: bool,
    flush_content: bool,
    polarity: PaneSurfacePolarity,
    content: Vec<AnyElement>,
}

impl PaneCard {
    #[must_use]
    pub fn new(title: impl Into<SharedString>) -> Self {
        Self {
            title: title.into(),
            subtitle: None,
            leading_icon: None,
            focused: false,
            flush_edges: false,
            flush_content: false,
            polarity: PaneSurfacePolarity::FollowApp,
            content: Vec::new(),
        }
    }

    #[must_use]
    pub fn subtitle(mut self, subtitle: impl Into<SharedString>) -> Self {
        self.subtitle = Some(subtitle.into());
        self
    }

    #[must_use]
    pub const fn leading_icon(mut self, kind: LucideIcon) -> Self {
        self.leading_icon = Some(kind);
        self
    }

    #[must_use]
    pub const fn focused(mut self, focused: bool) -> Self {
        self.focused = focused;
        self
    }

    #[must_use]
    pub const fn flush_edges(mut self, flush: bool) -> Self {
        self.flush_edges = flush;
        self
    }

    #[must_use]
    pub const fn flush_content(mut self, flush: bool) -> Self {
        self.flush_content = flush;
        self
    }

    #[must_use]
    pub const fn polarity(mut self, polarity: PaneSurfacePolarity) -> Self {
        self.polarity = polarity;
        self
    }

    #[must_use]
    pub fn child(mut self, element: impl IntoElement) -> Self {
        self.content.push(element.into_any_element());
        self
    }

    #[must_use]
    pub fn build(self, theme: &OrcaTheme) -> AnyElement {
        let surface = match self.polarity {
            PaneSurfacePolarity::FollowApp => theme.background(),
            PaneSurfacePolarity::Editor => theme.editor_surface(),
        };
        let header_fg = if self.focused {
            theme.foreground()
        } else {
            theme.muted_foreground()
        };
        let mut header = div()
            .flex()
            .w_full()
            .h(px(theme.spacing().pane_card_header_height))
            .flex_shrink_0()
            .items_center()
            .justify_between()
            .gap(px(8.0))
            .px(px(10.0))
            .bg(surface);

        let mut left = div().flex().items_center().gap(px(6.0)).min_w_0();
        if let Some(kind) = self.leading_icon {
            left = left.child(icon(kind, px(12.0), header_fg));
        }
        left = left.child(
            div()
                .truncate()
                .text_size(px(theme.fonts().xs2.px))
                .font_weight(FontWeight::MEDIUM)
                .text_color(header_fg)
                .child(self.title),
        );
        header = header.child(left);
        if let Some(sub) = self.subtitle {
            header = header.child(
                div()
                    .truncate()
                    .text_size(px(theme.fonts().xs3.px))
                    .text_color(theme.muted_foreground())
                    .child(sub),
            );
        }

        let mut card = div()
            .flex()
            .flex_col()
            .size_full()
            .min_w_0()
            .min_h_0()
            .bg(surface)
            .overflow_hidden();
        if !self.flush_edges {
            let border_color = if self.focused {
                theme.sidebar_border()
            } else {
                theme.border()
            };
            card = card
                .rounded(px(theme.radii().md))
                .border_1()
                .border_color(border_color);
        }

        let mut body = div().flex().flex_col().flex_1().min_h_0().min_w_0();
        if !self.flush_content {
            body = body.px(px(10.0)).pb(px(10.0)).gap(px(4.0));
        }

        card.child(header)
            .child(body.children(self.content))
            .into_any_element()
    }
}
