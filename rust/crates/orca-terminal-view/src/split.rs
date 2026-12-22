//! Split-pane layout tree and GPUI workspace view for terminals.
//!
//! Each terminal pane renders a quiet borderless sans header (`h-pane-card-header`)
//! whose polarity follows the terminal's own background color per `docs/STYLEGUIDE.md`.

use std::collections::HashMap;

use gpui::{
    AnyElement, AppContext as _, Bounds, Context, CursorStyle, Entity, FocusHandle, Focusable,
    FontWeight, InteractiveElement as _, IntoElement, KeyDownEvent, MouseButton, MouseDownEvent,
    MouseMoveEvent, MouseUpEvent, ParentElement as _, Pixels, Point as GpuiPoint, Render,
    SharedString, StatefulInteractiveElement as _, Styled as _, Window, canvas, div, px,
};
use orca_ui::{LucideIcon, OrcaTheme, icon};

use crate::floating::{FloatingDragKind, FloatingRect, FloatingTerminalState};
use crate::keys::{TerminalShortcut, resolve_terminal_shortcut};
use crate::session::{DEFAULT_SCROLLBACK, TerminalSession};
pub use crate::split_layout::{FocusDirection, PaneId, SplitAxis, SplitLayout, SplitNode};
use crate::view::TerminalView;

/// Matches Orca's default terminal split divider thickness (3px per `docs/STYLEGUIDE.md`).
const TERMINAL_DIVIDER_PX: f32 = 3.0;

#[derive(Clone, Debug)]
struct ActiveDividerDrag {
    path: Vec<bool>,
    axis: SplitAxis,
    start_pos: GpuiPoint<Pixels>,
    start_ratio: f32,
    container_extent: f32,
}

#[derive(Clone, Debug)]
pub(crate) struct ActiveFloatingDrag {
    kind: FloatingDragKind,
    start_pos: GpuiPoint<Pixels>,
    start_rect: FloatingRect,
}

pub type SessionFactory = Box<dyn Fn(PaneId) -> TerminalSession>;

/// Interactive split-pane terminal workspace with optional floating terminal overlay.
pub struct SplitTerminalView {
    layout: SplitLayout,
    panes: HashMap<PaneId, Entity<TerminalView>>,
    pane_titles: HashMap<PaneId, SharedString>,
    next_id: PaneId,
    session_factory: SessionFactory,
    focus_handle: FocusHandle,
    divider_drag: Option<ActiveDividerDrag>,
    split_bounds: std::rc::Rc<std::cell::RefCell<HashMap<Vec<bool>, Bounds<Pixels>>>>,
    container_bounds: std::rc::Rc<std::cell::Cell<Option<Bounds<Pixels>>>>,
    pub(crate) floating: FloatingTerminalState,
    pub(crate) floating_view: Option<Entity<TerminalView>>,
    pub(crate) floating_drag: Option<ActiveFloatingDrag>,
}

impl SplitTerminalView {
    #[must_use]
    pub fn new(initial: Entity<TerminalView>, cx: &mut Context<Self>) -> Self {
        let mut panes = HashMap::new();
        panes.insert(1, initial);
        let mut pane_titles = HashMap::new();
        pane_titles.insert(1, "Terminal 1".into());
        Self {
            layout: SplitLayout::single(1),
            panes,
            pane_titles,
            next_id: 2,
            session_factory: Box::new(|_| TerminalSession::headless(80, 24, DEFAULT_SCROLLBACK)),
            focus_handle: cx.focus_handle(),
            divider_drag: None,
            split_bounds: std::rc::Rc::new(std::cell::RefCell::new(HashMap::new())),
            container_bounds: std::rc::Rc::new(std::cell::Cell::new(None)),
            floating: FloatingTerminalState::default(),
            floating_view: None,
            floating_drag: None,
        }
    }

    #[must_use]
    pub fn with_session_factory(
        mut self,
        factory: impl Fn(PaneId) -> TerminalSession + 'static,
    ) -> Self {
        self.session_factory = Box::new(factory);
        self
    }

    pub fn restore_layout(
        &mut self,
        layout: SplitLayout,
        panes: HashMap<PaneId, Entity<TerminalView>>,
    ) {
        self.next_id = panes
            .keys()
            .max()
            .copied()
            .unwrap_or_default()
            .saturating_add(1);
        self.pane_titles =
            Iterator::map(panes.keys(), |id| (*id, format!("Terminal {id}").into())).collect();
        self.panes = panes;
        self.layout = layout;
    }
    pub fn set_pane_title(&mut self, pane_id: PaneId, title: impl Into<SharedString>) {
        self.pane_titles.insert(pane_id, title.into());
    }

    #[must_use]
    pub fn layout(&self) -> &SplitLayout {
        &self.layout
    }

    #[must_use]
    pub fn pane_view(&self, pane_id: PaneId) -> Option<Entity<TerminalView>> {
        self.panes.get(&pane_id).cloned()
    }

    #[must_use]
    pub fn active_view(&self) -> Option<Entity<TerminalView>> {
        self.panes.get(&self.layout.focused).cloned()
    }

    #[must_use]
    pub fn all_views(&self) -> Vec<Entity<TerminalView>> {
        let mut out: Vec<_> = self.panes.values().cloned().collect();
        if let Some(f) = &self.floating_view {
            out.push(f.clone());
        }
        out
    }

    pub fn set_visible(&self, visible: bool, cx: &mut gpui::App) {
        for view in self.all_views() {
            view.update(cx, |v, cx| v.set_visible(visible, cx));
        }
    }

    pub fn terminate_all_async(&self, is_agent: bool, cx: &gpui::App) {
        for view in self.all_views() {
            view.read(cx).session().terminate_async(is_agent);
        }
    }

    pub fn collect_pty_items(
        &self,
        preserve_bg: bool,
        cx: &gpui::App,
    ) -> Vec<(std::sync::Arc<orca_pty::PtySession>, bool)> {
        self.all_views()
            .into_iter()
            .filter_map(|v| v.read(cx).session().pty_arc().map(|p| (p, preserve_bg)))
            .collect()
    }

    pub fn collect_retire_plans(
        &self,
        is_agent: bool,
        cx: &gpui::App,
    ) -> Vec<orca_pty::TerminatePlan> {
        self.all_views()
            .into_iter()
            .filter_map(|v| v.read(cx).session().start_retire(is_agent))
            .collect()
    }

    pub fn terminate_all(&self, cx: &gpui::App) {
        for view in self.all_views() {
            view.read(cx).session().terminate();
        }
    }

    #[must_use]
    pub fn floating_state(&self) -> &FloatingTerminalState {
        &self.floating
    }

    #[must_use]
    pub fn floating_view(&self) -> Option<Entity<TerminalView>> {
        self.floating_view.clone()
    }

    /// Split `target` (or focused pane) with an existing `TerminalView` entity.
    pub fn split_with_view(
        &mut self,
        axis: SplitAxis,
        target: Option<PaneId>,
        view: Entity<TerminalView>,
        title: impl Into<SharedString>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> PaneId {
        let new_id = self.next_id;
        self.next_id += 1;
        let anchor = target.unwrap_or(self.layout.focused);
        self.panes.insert(new_id, view.clone());
        self.pane_titles.insert(new_id, title.into());
        self.layout.split_pane(anchor, axis, new_id);
        let handle = view.read(cx).focus_handle(cx);
        window.focus(&handle, cx);
        cx.notify();
        new_id
    }

    /// Split the focused pane creating a new session via `session_factory`.
    pub fn split_focused(
        &mut self,
        axis: SplitAxis,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> PaneId {
        let new_id = self.next_id;
        let session = (self.session_factory)(new_id);
        let view = cx.new(|cx| TerminalView::new(session, cx));
        self.split_with_view(axis, None, view, format!("Terminal {new_id}"), window, cx)
    }

    pub fn close_pane(
        &mut self,
        target: PaneId,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let Some(next) = self.layout.close_pane(target) else {
            return false;
        };
        if let Some(removed) = self.panes.remove(&target) {
            removed.read(cx).session().clear_status();
            removed.read(cx).session().terminate_async(false);
        }
        self.pane_titles.remove(&target);
        if let Some(view) = self.panes.get(&next) {
            let handle = view.read(cx).focus_handle(cx);
            window.focus(&handle, cx);
        }
        cx.notify();
        true
    }

    pub fn set_split_ratio(&mut self, path: &[bool], ratio: f32, cx: &mut Context<Self>) {
        if self.layout.set_ratio(path, ratio) {
            cx.notify();
        }
    }

    pub fn set_floating_view(
        &mut self,
        view: Entity<TerminalView>,
        open: bool,
        cx: &mut Context<Self>,
    ) {
        self.floating_view = Some(view);
        self.floating.open = open;
        cx.notify();
    }

    pub fn toggle_floating(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.floating.toggle();
        if self.floating.open {
            if self.floating_view.is_none() {
                let session = (self.session_factory)(0);
                self.floating_view = Some(cx.new(|cx| TerminalView::new(session, cx)));
            }
            if let Some(view) = &self.floating_view {
                let handle = view.read(cx).focus_handle(cx);
                window.focus(&handle, cx);
            }
        } else if let Some(view) = self.panes.get(&self.layout.focused) {
            let handle = view.read(cx).focus_handle(cx);
            window.focus(&handle, cx);
        }
        cx.notify();
    }

    fn focus_pane(&mut self, pane_id: PaneId, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(view) = self.panes.get(&pane_id) {
            self.layout.focused = pane_id;
            let handle = view.read(cx).focus_handle(cx);
            window.focus(&handle, cx);
            cx.notify();
        }
    }

    fn handle_key_down(
        &mut self,
        event: &KeyDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(shortcut) = resolve_terminal_shortcut(&event.keystroke, cx.try_global(), false)
        else {
            return;
        };
        match shortcut {
            TerminalShortcut::SplitHorizontal => {
                self.split_focused(SplitAxis::Horizontal, window, cx);
                cx.stop_propagation();
            }
            TerminalShortcut::SplitVertical => {
                self.split_focused(SplitAxis::Vertical, window, cx);
                cx.stop_propagation();
            }
            TerminalShortcut::ClosePane => {
                if self.floating.open
                    && self
                        .floating_view
                        .as_ref()
                        .is_some_and(|v| v.read(cx).focus_handle(cx).is_focused(window))
                {
                    self.toggle_floating(window, cx);
                } else {
                    self.close_pane(self.layout.focused, window, cx);
                }
                cx.stop_propagation();
            }
            TerminalShortcut::FocusNextPane => {
                let next = self.layout.focus_next();
                self.focus_pane(next, window, cx);
                cx.stop_propagation();
            }
            TerminalShortcut::FocusPrevPane => {
                let prev = self.layout.focus_prev();
                self.focus_pane(prev, window, cx);
                cx.stop_propagation();
            }
            TerminalShortcut::FocusPaneLeft => {
                if let Some(next) = self.layout.focus_direction(FocusDirection::Left) {
                    self.focus_pane(next, window, cx);
                }
                cx.stop_propagation();
            }
            TerminalShortcut::FocusPaneRight => {
                if let Some(next) = self.layout.focus_direction(FocusDirection::Right) {
                    self.focus_pane(next, window, cx);
                }
                cx.stop_propagation();
            }
            TerminalShortcut::FocusPaneUp => {
                if let Some(next) = self.layout.focus_direction(FocusDirection::Up) {
                    self.focus_pane(next, window, cx);
                }
                cx.stop_propagation();
            }
            TerminalShortcut::FocusPaneDown => {
                if let Some(next) = self.layout.focus_direction(FocusDirection::Down) {
                    self.focus_pane(next, window, cx);
                }
                cx.stop_propagation();
            }
            TerminalShortcut::ToggleFloatingTerminal => {
                self.toggle_floating(window, cx);
                cx.stop_propagation();
            }
            _ => {}
        }
    }

    pub(crate) fn start_floating_drag(&mut self, kind: FloatingDragKind, pos: GpuiPoint<Pixels>) {
        self.floating_drag = Some(ActiveFloatingDrag {
            kind,
            start_pos: pos,
            start_rect: self.floating.rect,
        });
    }

    fn handle_mouse_move(
        &mut self,
        event: &MouseMoveEvent,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if event.pressed_button != Some(MouseButton::Left) {
            if self.divider_drag.take().is_some() || self.floating_drag.take().is_some() {
                cx.notify();
            }
            return;
        }
        if let Some(drag) = self.divider_drag.clone() {
            let delta = match drag.axis {
                SplitAxis::Horizontal => f32::from(event.position.x - drag.start_pos.x),
                SplitAxis::Vertical => f32::from(event.position.y - drag.start_pos.y),
            };
            let extent = drag.container_extent.max(1.0);
            let next_ratio = drag.start_ratio + delta / extent;
            self.layout.set_ratio(&drag.path, next_ratio);
            cx.notify();
            return;
        }
        if let Some(drag) = self.floating_drag.clone() {
            let dx = f32::from(event.position.x - drag.start_pos.x);
            let dy = f32::from(event.position.y - drag.start_pos.y);
            let (vw, vh) = self.container_bounds.get().map_or((1280.0, 800.0), |b| {
                (f32::from(b.size.width), f32::from(b.size.height))
            });
            self.floating.rect = drag.start_rect.apply_drag(drag.kind, dx, dy, vw, vh);
            cx.notify();
        }
    }

    fn handle_mouse_up(
        &mut self,
        _event: &MouseUpEvent,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.divider_drag.take().is_some() || self.floating_drag.take().is_some() {
            cx.notify();
        }
    }

    fn render_node(
        &self,
        node: &SplitNode,
        path: Vec<bool>,
        theme: &OrcaTheme,
        can_close: bool,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        match node {
            SplitNode::Leaf(id) => self.render_leaf(*id, theme, can_close, cx),
            SplitNode::Split {
                axis,
                ratio,
                first,
                second,
            } => {
                let mut first_path = path.clone();
                first_path.push(false);
                let mut second_path = path.clone();
                second_path.push(true);

                let first_el = self.render_node(first, first_path, theme, true, cx);
                let second_el = self.render_node(second, second_path, theme, true, cx);

                let drag_path = path.clone();
                let split_bounds = self.split_bounds.clone();
                let divider_axis = *axis;
                let divider_ratio = *ratio;

                let is_dragging = self.divider_drag.as_ref().is_some_and(|d| d.path == path);
                let divider_color = if is_dragging {
                    theme.split_divider_hover()
                } else {
                    theme.split_divider()
                };

                let bounds_path = path.clone();
                let bounds_map = self.split_bounds.clone();
                let tracker = canvas(
                    move |bounds, _w, _cx| {
                        bounds_map.borrow_mut().insert(bounds_path, bounds);
                    },
                    |_, _, _, _| {},
                )
                .absolute()
                .inset_0();

                let divider = match axis {
                    SplitAxis::Horizontal => div()
                        .id(SharedString::from(format!("split-div-{path:?}")))
                        .flex_shrink_0()
                        .w(px(TERMINAL_DIVIDER_PX))
                        .h_full()
                        .bg(divider_color)
                        .cursor(CursorStyle::ResizeLeftRight)
                        .on_mouse_down(
                            MouseButton::Left,
                            cx.listener(move |this, ev: &MouseDownEvent, _, cx| {
                                let extent = split_bounds
                                    .borrow()
                                    .get(&drag_path)
                                    .map_or(800.0, |b| f32::from(b.size.width));
                                this.divider_drag = Some(ActiveDividerDrag {
                                    path: drag_path.clone(),
                                    axis: divider_axis,
                                    start_pos: ev.position,
                                    start_ratio: divider_ratio,
                                    container_extent: extent,
                                });
                                cx.stop_propagation();
                            }),
                        ),
                    SplitAxis::Vertical => div()
                        .id(SharedString::from(format!("split-div-{path:?}")))
                        .flex_shrink_0()
                        .h(px(TERMINAL_DIVIDER_PX))
                        .w_full()
                        .bg(divider_color)
                        .cursor(CursorStyle::ResizeUpDown)
                        .on_mouse_down(
                            MouseButton::Left,
                            cx.listener(move |this, ev: &MouseDownEvent, _, cx| {
                                let extent = split_bounds
                                    .borrow()
                                    .get(&drag_path)
                                    .map_or(600.0, |b| f32::from(b.size.height));
                                this.divider_drag = Some(ActiveDividerDrag {
                                    path: drag_path.clone(),
                                    axis: divider_axis,
                                    start_pos: ev.position,
                                    start_ratio: divider_ratio,
                                    container_extent: extent,
                                });
                                cx.stop_propagation();
                            }),
                        ),
                };

                let mut container = div()
                    .relative()
                    .flex()
                    .flex_1()
                    .size_full()
                    .min_w_0()
                    .min_h_0();
                container = match axis {
                    SplitAxis::Horizontal => container.flex_row(),
                    SplitAxis::Vertical => container.flex_col(),
                };
                container
                    .child(tracker)
                    .child(
                        div()
                            .flex()
                            .min_w_0()
                            .min_h_0()
                            .overflow_hidden()
                            .flex_grow(ratio.max(0.05))
                            .flex_basis(px(0.0))
                            .map(|el| {
                                if *axis == SplitAxis::Horizontal {
                                    el.h_full()
                                } else {
                                    el.w_full()
                                }
                            })
                            .child(first_el),
                    )
                    .child(divider)
                    .child(
                        div()
                            .flex()
                            .min_w_0()
                            .min_h_0()
                            .overflow_hidden()
                            .flex_grow((1.0 - *ratio).max(0.05))
                            .flex_basis(px(0.0))
                            .map(|el| {
                                if *axis == SplitAxis::Horizontal {
                                    el.h_full()
                                } else {
                                    el.w_full()
                                }
                            })
                            .child(second_el),
                    )
                    .into_any_element()
            }
        }
    }

    fn render_leaf(
        &self,
        pane_id: PaneId,
        theme: &OrcaTheme,
        can_close: bool,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let focused = self.layout.focused == pane_id;
        let Some(view) = self.panes.get(&pane_id).cloned() else {
            return div().flex_1().into_any_element();
        };

        let palette = view.read(cx).effective_palette(theme);
        let (header_fg, header_muted, header_border) = palette.pane_header_colors(focused);
        let grid = view.read(cx).session().grid_size();
        let fallback_title = self
            .pane_titles
            .get(&pane_id)
            .cloned()
            .unwrap_or_else(|| format!("Terminal {pane_id}").into());
        let title = view
            .read(cx)
            .session()
            .title()
            .map(SharedString::from)
            .unwrap_or(fallback_title);
        let subtitle = format!("{}×{}", grid.cols, grid.rows);

        // Borderless sans pane card header matching STYLEGUIDE (`h-pane-card-header`, text-2xs, font-medium)
        // with polarity following the terminal's own background rather than the app theme.
        let mut header = div()
            .id(SharedString::from(format!("pane-header-{pane_id}")))
            .flex()
            .w_full()
            .h(px(theme.spacing().pane_card_header_height))
            .flex_shrink_0()
            .items_center()
            .justify_between()
            .gap(px(8.0))
            .px(px(10.0))
            .bg(palette.background)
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
            );

        let mut right = div()
            .flex()
            .items_center()
            .gap(px(6.0))
            .flex_shrink_0()
            .child(
                div()
                    .text_size(px(theme.fonts().xs3.px))
                    .text_color(header_muted)
                    .child(subtitle),
            );
        if can_close {
            right = right.child(
                div()
                    .id(SharedString::from(format!("pane-close-{pane_id}")))
                    .flex()
                    .items_center()
                    .justify_center()
                    .w(px(18.0))
                    .h(px(18.0))
                    .rounded(px(theme.radii().sm))
                    .on_click(cx.listener(move |this, _, window, cx| {
                        this.close_pane(pane_id, window, cx);
                    }))
                    .child(icon(LucideIcon::X, px(11.0), header_muted)),
            );
        }
        header = header.child(right);

        div()
            .id(SharedString::from(format!("pane-card-{pane_id}")))
            .flex()
            .flex_col()
            .size_full()
            .min_w_0()
            .min_h_0()
            .overflow_hidden()
            .bg(palette.background)
            .border_1()
            .border_color(if focused {
                header_border
            } else {
                gpui::transparent_black()
            })
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(move |this, _, _, cx| {
                    if this.layout.focused != pane_id {
                        this.layout.focused = pane_id;
                        cx.notify();
                    }
                }),
            )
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
            .into_any_element()
    }
}

trait MapExt: Sized {
    fn map<R>(self, f: impl FnOnce(Self) -> R) -> R {
        f(self)
    }
}
impl<T> MapExt for T {}

impl Focusable for SplitTerminalView {
    fn focus_handle(&self, _cx: &gpui::App) -> FocusHandle {
        self.focus_handle.clone()
    }
}

impl Render for SplitTerminalView {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = OrcaTheme::from_app(cx);
        let can_close = self.layout.pane_count() > 1;
        let tree = self.render_node(&self.layout.root, Vec::new(), &theme, can_close, cx);
        let c_bounds = self.container_bounds.clone();
        let tracker = canvas(
            move |bounds, _w, _cx| {
                c_bounds.set(Some(bounds));
            },
            |_, _, _, _| {},
        )
        .absolute()
        .inset_0();

        let mut root = div()
            .id("split-terminal-workspace")
            .relative()
            .flex()
            .flex_1()
            .size_full()
            .min_w_0()
            .min_h_0()
            .overflow_hidden()
            .bg(theme.background())
            .track_focus(&self.focus_handle)
            .on_key_down(cx.listener(Self::handle_key_down))
            .on_mouse_move(cx.listener(Self::handle_mouse_move))
            .on_mouse_up(MouseButton::Left, cx.listener(Self::handle_mouse_up))
            .child(tracker)
            .child(tree);

        if let Some(overlay) = self.render_floating_overlay(&theme, cx) {
            root = root.child(overlay);
        }
        root
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn terminal_surface_polarity_follows_terminal_background() {
        let dark = crate::colors::TerminalPalette::from_theme(&OrcaTheme::dark());
        let light = crate::colors::TerminalPalette::from_theme(&OrcaTheme::light());
        assert!(dark.is_dark_surface());
        assert!(!light.is_dark_surface());
        let (dark_fg, _, _) = dark.pane_header_colors(true);
        let (light_fg, _, _) = light.pane_header_colors(true);
        assert!(dark_fg.l > 0.7);
        assert!(light_fg.l < 0.3);
    }
}
