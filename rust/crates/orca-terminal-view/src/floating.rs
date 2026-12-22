//! Floating terminal overlay state and GPUI rendering (toggle, drag-move, edge/corner resize).

use gpui::{
    AnyElement, Context, CursorStyle, FontWeight, InteractiveElement as _, IntoElement,
    MouseButton, MouseDownEvent, ParentElement as _, SharedString, StatefulInteractiveElement as _,
    Styled as _, div, px,
};
use orca_ui::{LucideIcon, OrcaTheme, icon};

use crate::split::SplitTerminalView;

const MIN_FLOAT_WIDTH: f32 = 320.0;
const MIN_FLOAT_HEIGHT: f32 = 200.0;
const RESIZE_HANDLE_PX: f32 = 8.0;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FloatingDragKind {
    Move,
    ResizeRight,
    ResizeBottom,
    ResizeCorner,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct FloatingRect {
    pub x: f32,
    pub y: f32,
    pub width: f32,
    pub height: f32,
}

impl Default for FloatingRect {
    fn default() -> Self {
        Self {
            x: 340.0,
            y: 120.0,
            width: 520.0,
            height: 320.0,
        }
    }
}

impl FloatingRect {
    /// Apply a drag delta for move or resize while clamping to viewport and minimum sizes.
    #[must_use]
    pub fn apply_drag(
        self,
        kind: FloatingDragKind,
        dx: f32,
        dy: f32,
        viewport_w: f32,
        viewport_h: f32,
    ) -> Self {
        let max_w = viewport_w.max(MIN_FLOAT_WIDTH);
        let max_h = viewport_h.max(MIN_FLOAT_HEIGHT);
        let mut next = self;
        match kind {
            FloatingDragKind::Move => {
                next.x = (self.x + dx).clamp(0.0, (max_w - self.width).max(0.0));
                next.y = (self.y + dy).clamp(0.0, (max_h - self.height).max(0.0));
            }
            FloatingDragKind::ResizeRight => {
                next.width =
                    (self.width + dx).clamp(MIN_FLOAT_WIDTH, (max_w - self.x).max(MIN_FLOAT_WIDTH));
            }
            FloatingDragKind::ResizeBottom => {
                next.height = (self.height + dy)
                    .clamp(MIN_FLOAT_HEIGHT, (max_h - self.y).max(MIN_FLOAT_HEIGHT));
            }
            FloatingDragKind::ResizeCorner => {
                next.width =
                    (self.width + dx).clamp(MIN_FLOAT_WIDTH, (max_w - self.x).max(MIN_FLOAT_WIDTH));
                next.height = (self.height + dy)
                    .clamp(MIN_FLOAT_HEIGHT, (max_h - self.y).max(MIN_FLOAT_HEIGHT));
            }
        }
        next
    }
}

#[derive(Clone, Debug, Default)]
pub struct FloatingTerminalState {
    pub open: bool,
    pub rect: FloatingRect,
}

impl FloatingTerminalState {
    pub fn toggle(&mut self) {
        self.open = !self.open;
    }

    pub fn set_rect(&mut self, rect: FloatingRect) {
        self.rect = rect;
    }
}

impl SplitTerminalView {
    pub(crate) fn render_floating_overlay(
        &self,
        theme: &OrcaTheme,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        if !self.floating.open {
            return None;
        }
        let view = self.floating_view.as_ref()?.clone();
        let rect = self.floating.rect;
        let palette = view.read(cx).effective_palette(theme);
        let (header_fg, header_muted, header_border) = palette.pane_header_colors(true);
        let title: SharedString = view
            .read(cx)
            .session()
            .title()
            .map(SharedString::from)
            .unwrap_or_else(|| "Floating Terminal".into());

        let header = div()
            .id("floating-terminal-header")
            .flex()
            .w_full()
            .h(px(theme.spacing().pane_card_header_height))
            .flex_shrink_0()
            .items_center()
            .justify_between()
            .px(px(10.0))
            .gap(px(8.0))
            .bg(palette.background)
            .border_b_1()
            .border_color(header_border)
            .cursor(CursorStyle::OpenHand)
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, ev: &MouseDownEvent, _, cx| {
                    this.start_floating_drag(FloatingDragKind::Move, ev.position);
                    cx.stop_propagation();
                }),
            )
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(6.0))
                    .min_w_0()
                    .child(icon(LucideIcon::Terminal, px(12.0), header_fg))
                    .child(
                        div()
                            .truncate()
                            .text_size(px(theme.fonts().xs2.px))
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(header_fg)
                            .child(title),
                    ),
            )
            .child(
                div()
                    .id("floating-terminal-close")
                    .flex()
                    .items_center()
                    .justify_center()
                    .w(px(18.0))
                    .h(px(18.0))
                    .rounded(px(theme.radii().sm))
                    .on_click(cx.listener(|this, _, window, cx| {
                        this.toggle_floating(window, cx);
                    }))
                    .child(icon(LucideIcon::X, px(11.0), header_muted)),
            );

        let right_resize = div()
            .id("floating-resize-right")
            .absolute()
            .top(px(theme.spacing().pane_card_header_height))
            .right(px(0.0))
            .bottom(px(RESIZE_HANDLE_PX))
            .w(px(RESIZE_HANDLE_PX))
            .cursor(CursorStyle::ResizeLeftRight)
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, ev: &MouseDownEvent, _, cx| {
                    this.start_floating_drag(FloatingDragKind::ResizeRight, ev.position);
                    cx.stop_propagation();
                }),
            );

        let bottom_resize = div()
            .id("floating-resize-bottom")
            .absolute()
            .left(px(0.0))
            .right(px(RESIZE_HANDLE_PX))
            .bottom(px(0.0))
            .h(px(RESIZE_HANDLE_PX))
            .cursor(CursorStyle::ResizeUpDown)
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, ev: &MouseDownEvent, _, cx| {
                    this.start_floating_drag(FloatingDragKind::ResizeBottom, ev.position);
                    cx.stop_propagation();
                }),
            );

        let corner_resize = div()
            .id("floating-resize-corner")
            .absolute()
            .right(px(0.0))
            .bottom(px(0.0))
            .w(px(RESIZE_HANDLE_PX + 4.0))
            .h(px(RESIZE_HANDLE_PX + 4.0))
            .cursor(CursorStyle::ResizeUpLeftDownRight)
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, ev: &MouseDownEvent, _, cx| {
                    this.start_floating_drag(FloatingDragKind::ResizeCorner, ev.position);
                    cx.stop_propagation();
                }),
            );

        Some(
            div()
                .id("floating-terminal-overlay")
                .absolute()
                .left(px(rect.x))
                .top(px(rect.y))
                .w(px(rect.width))
                .h(px(rect.height))
                .flex()
                .flex_col()
                .overflow_hidden()
                .rounded(px(theme.radii().md))
                .border_1()
                .border_color(theme.floating_border())
                .shadow(theme.floating_shadows())
                .bg(palette.background)
                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                .child(header)
                .child(
                    div()
                        .flex()
                        .flex_1()
                        .size_full()
                        .min_w_0()
                        .min_h_0()
                        .child(view),
                )
                .child(right_resize)
                .child(bottom_resize)
                .child(corner_resize)
                .into_any_element(),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn floating_rect_toggle_drag_move_and_resize_are_clamped() {
        let mut state = FloatingTerminalState::default();
        assert!(!state.open);
        state.toggle();
        assert!(state.open);

        let moved = state
            .rect
            .apply_drag(FloatingDragKind::Move, 9999.0, -500.0, 1000.0, 700.0);
        assert_eq!(moved.x, 1000.0 - state.rect.width);
        assert_eq!(moved.y, 0.0);

        let shrunk = state.rect.apply_drag(
            FloatingDragKind::ResizeCorner,
            -900.0,
            -900.0,
            1000.0,
            700.0,
        );
        assert_eq!(shrunk.width, MIN_FLOAT_WIDTH);
        assert_eq!(shrunk.height, MIN_FLOAT_HEIGHT);

        let grown = state.rect.apply_drag(
            FloatingDragKind::ResizeCorner,
            2000.0,
            2000.0,
            1000.0,
            700.0,
        );
        assert_eq!(grown.width, 1000.0 - state.rect.x);
        assert_eq!(grown.height, 700.0 - state.rect.y);
    }
}
