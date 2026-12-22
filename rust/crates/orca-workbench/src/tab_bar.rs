//! GPUI pane-group tab bar + split group view:
//! - Pill tabs (`h-pill`, rounded-md, no underline) per `docs/STYLEGUIDE.md`
//! - Drag-to-reorder insertion indicator
//! - Drag-to-split drop-zone overlay forwarding splits into T15 `SplitTerminalView`
//! - Focus dimming (soft active pill + muted strip actions on unfocused groups)
//! - Overflow menu via `orca_ui::primitives::DropdownMenu`
//! - Close button, dirty dot, and pinned tab indicator

use std::collections::HashMap;

use gpui::{
    AnyElement, AnyView, Context, Entity, FontWeight, InteractiveElement as _, IntoElement,
    MouseButton, ParentElement as _, Render, SharedString, StatefulInteractiveElement as _,
    Styled as _, Window, div, px,
};
use orca_terminal_view::{SplitAxis, SplitTerminalView};
use orca_ui::primitives::{DropdownMenu, MenuItem, PaneCard, PaneSurfacePolarity};
use orca_ui::{LucideIcon, OrcaTheme, icon};

use crate::tab_groups::{
    ActiveTabDrag, GroupId, GroupSplitNode, TabDropZone, TabGroupLayout, TabGroupState, TabId,
    WorkbenchTab, WorkbenchTabKind,
};

/// Tab-group host view managing pill tab strips, drag state, overflow menus, and split groups.
pub struct TabGroupTreeView {
    pub layout: TabGroupLayout,
    pub drag: Option<ActiveTabDrag>,
    overflow_open_group: Option<GroupId>,
    terminal_views: HashMap<GroupId, Entity<SplitTerminalView>>,
    pub(crate) remote: Option<(TabId, AnyView)>,
    pub(crate) editors: HashMap<TabId, Entity<orca_editor::Editor>>,
    pub(crate) custom_views: HashMap<TabId, AnyView>,
}

impl TabGroupTreeView {
    #[must_use]
    pub fn new(layout: TabGroupLayout) -> Self {
        Self {
            layout,
            drag: None,
            overflow_open_group: None,
            terminal_views: HashMap::new(),
            remote: None,
            editors: HashMap::new(),
            custom_views: HashMap::new(),
        }
    }

    pub fn attach_terminal_view(
        &mut self,
        group_id: GroupId,
        split_view: Entity<SplitTerminalView>,
    ) {
        self.terminal_views.insert(group_id, split_view);
    }

    pub fn attach_tab_view(&mut self, tab_id: TabId, view: AnyView) {
        self.custom_views.insert(tab_id, view);
    }

    #[cfg(feature = "gate")]
    pub fn active_editor_text(&self, cx: &gpui::App) -> Option<String> {
        let group = self.layout.groups.get(&self.layout.focused_group_id)?;
        let active_id = group.active_tab_id?;
        self.editors.get(&active_id)?.read(cx).text()
    }

    #[cfg(feature = "gate")]
    pub fn active_review_text(&self, cx: &gpui::App) -> Option<String> {
        let group = self.layout.groups.get(&self.layout.focused_group_id)?;
        let active_id = group.active_tab_id?;
        self.custom_views
            .get(&active_id)?
            .clone()
            .downcast::<crate::review::Review>()
            .ok()
            .map(|r| r.read(cx).doc_text())
    }

    /// Triggers a split on the attached T15 `SplitTerminalView` when dragging a terminal tab
    /// to an edge zone inside the same group, or splits the tab-group tree otherwise.
    pub fn commit_drop(
        &mut self,
        source_group_id: GroupId,
        tab_id: TabId,
        target_group_id: GroupId,
        zone: TabDropZone,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        self.drag = None;
        if source_group_id == target_group_id
            && let Some((axis, _)) = zone.split_axis()
            && let Some(split_view) = self.terminal_views.get(&target_group_id).cloned()
            && let Some(tab) = self
                .layout
                .groups
                .get(&target_group_id)
                .and_then(|g| g.tabs.iter().find(|t| t.id == tab_id))
            && tab.kind == WorkbenchTabKind::Terminal
        {
            split_view.update(cx, |sv, cx| {
                let _ = sv.split_focused(axis, window, cx);
            });
            cx.notify();
            return true;
        }
        let changed = self
            .layout
            .drop_tab(source_group_id, tab_id, target_group_id, zone);
        if changed {
            cx.notify();
        }
        changed
    }

    fn render_node(
        &self,
        node: &GroupSplitNode,
        has_split: bool,
        theme: &OrcaTheme,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        match node {
            GroupSplitNode::Leaf(group_id) => {
                if let Some(group) = self.layout.groups.get(group_id) {
                    self.render_group_panel(group, has_split, theme, cx)
                } else {
                    div().flex_1().into_any_element()
                }
            }
            GroupSplitNode::Split {
                axis,
                ratio,
                first,
                second,
            } => {
                let first_el = self.render_node(first, true, theme, cx);
                let second_el = self.render_node(second, true, theme, cx);
                let mut container = div().flex().flex_1().size_full().min_w_0().min_h_0();
                let r = (*ratio).clamp(0.12, 0.88);
                match axis {
                    SplitAxis::Horizontal => {
                        container = container
                            .flex_row()
                            .child(
                                div()
                                    .flex()
                                    .flex_grow(r)
                                    .flex_basis(px(0.0))
                                    .h_full()
                                    .min_w_0()
                                    .child(first_el),
                            )
                            .child(
                                div()
                                    .w(px(1.0))
                                    .h_full()
                                    .flex_shrink_0()
                                    .bg(theme.split_divider()),
                            )
                            .child(
                                div()
                                    .flex()
                                    .flex_grow(1.0 - r)
                                    .flex_basis(px(0.0))
                                    .h_full()
                                    .min_w_0()
                                    .child(second_el),
                            );
                    }
                    SplitAxis::Vertical => {
                        container = container
                            .flex_col()
                            .child(
                                div()
                                    .flex()
                                    .flex_grow(r)
                                    .flex_basis(px(0.0))
                                    .w_full()
                                    .min_h_0()
                                    .child(first_el),
                            )
                            .child(
                                div()
                                    .h(px(1.0))
                                    .w_full()
                                    .flex_shrink_0()
                                    .bg(theme.split_divider()),
                            )
                            .child(
                                div()
                                    .flex()
                                    .flex_grow(1.0 - r)
                                    .flex_basis(px(0.0))
                                    .w_full()
                                    .min_h_0()
                                    .child(second_el),
                            );
                    }
                }
                container.into_any_element()
            }
        }
    }

    fn render_group_panel(
        &self,
        group: &TabGroupState,
        has_split: bool,
        theme: &OrcaTheme,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let group_id = group.id;
        let is_focused = !has_split || self.layout.focused_group_id == group_id;
        let strip_actions_opacity = if is_focused { 1.0 } else { 0.55 };

        let mut strip_tabs = div()
            .flex()
            .flex_1()
            .min_w_0()
            .items_center()
            .gap(px(theme.spacing().tab_strip_gap))
            .overflow_hidden();

        for (idx, tab) in group.tabs.iter().enumerate() {
            let show_insert_before = self.drag.as_ref().is_some_and(|d| {
                d.hover_group_id == Some(group_id) && d.hover_insert_index == Some(idx)
            });
            if show_insert_before {
                strip_tabs = strip_tabs.child(
                    div()
                        .w(px(2.0))
                        .h(px(theme.spacing().pill_height - 4.0))
                        .rounded(px(999.0))
                        .bg(theme.ring())
                        .flex_shrink_0(),
                );
            }
            let active = group.active_tab_id == Some(tab.id);
            strip_tabs = strip_tabs
                .child(self.render_pill_tab(group_id, idx, tab, active, is_focused, theme, cx));
        }

        let hover_bg = theme.tab_hover();
        let overflow_open = self.overflow_open_group == Some(group_id);
        let strip = div()
            .flex()
            .w_full()
            .h(px(theme.spacing().split_tab_strip_height))
            .flex_shrink_0()
            .items_center()
            .justify_between()
            .gap(px(6.0))
            .px(px(theme.spacing().tab_strip_inset))
            .bg(theme.background())
            .border_b_1()
            .border_color(theme.strip_border())
            .child(strip_tabs)
            .child(
                div()
                    .flex()
                    .flex_shrink_0()
                    .items_center()
                    .gap(px(2.0))
                    .opacity(strip_actions_opacity)
                    .child(
                        div()
                            .id(SharedString::from(format!("tab-new-{group_id}")))
                            .flex()
                            .size(px(22.0))
                            .items_center()
                            .justify_center()
                            .rounded(px(theme.radii().sm))
                            .cursor_pointer()
                            .hover(move |s| s.bg(hover_bg))
                            .on_click(cx.listener(move |this, _, _, cx| {
                                let _ = this.layout.add_tab(
                                    group_id,
                                    "ws-t74a".into(),
                                    "Shell".into(),
                                    WorkbenchTabKind::Terminal,
                                );
                                cx.notify();
                            }))
                            .child(icon(LucideIcon::Plus, px(13.0), theme.muted_foreground())),
                    )
                    .child(
                        div()
                            .id(SharedString::from(format!("tab-split-r-{group_id}")))
                            .flex()
                            .size(px(22.0))
                            .items_center()
                            .justify_center()
                            .rounded(px(theme.radii().sm))
                            .cursor_pointer()
                            .hover(move |s| s.bg(hover_bg))
                            .on_click(cx.listener(move |this, _, window, cx| {
                                if let Some(sv) = this.terminal_views.get(&group_id).cloned() {
                                    sv.update(cx, |s, cx| {
                                        let _ = s.split_focused(SplitAxis::Horizontal, window, cx);
                                    });
                                } else {
                                    let _ = this.layout.split_group_with_tab(
                                        group_id,
                                        SplitAxis::Horizontal,
                                        false,
                                        WorkbenchTab {
                                            id: 900 + group_id,
                                            workspace_id: "ws-t74a".into(),
                                            title: "Split".into(),
                                            kind: WorkbenchTabKind::Terminal,
                                            dirty: false,
                                            pinned: false,
                                            has_activity: false,
                                        },
                                    );
                                }
                                cx.notify();
                            }))
                            .child(icon(
                                LucideIcon::Columns2,
                                px(13.0),
                                theme.muted_foreground(),
                            )),
                    )
                    .child(
                        div()
                            .id(SharedString::from(format!("tab-overflow-{group_id}")))
                            .flex()
                            .size(px(22.0))
                            .items_center()
                            .justify_center()
                            .rounded(px(theme.radii().sm))
                            .bg(if overflow_open {
                                theme.tab_active()
                            } else {
                                gpui::transparent_black()
                            })
                            .cursor_pointer()
                            .hover(move |s| s.bg(hover_bg))
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.overflow_open_group =
                                    if this.overflow_open_group == Some(group_id) {
                                        None
                                    } else {
                                        Some(group_id)
                                    };
                                cx.notify();
                            }))
                            .child(icon(
                                LucideIcon::MoreHorizontal,
                                px(13.0),
                                theme.muted_foreground(),
                            )),
                    ),
            );

        let bounds = std::rc::Rc::new(std::cell::Cell::new(None));
        let capture = bounds.clone();
        let zone = move |position: gpui::Point<gpui::Pixels>| {
            bounds
                .get()
                .map(|rect| crate::resolve_drop_zone(rect, position.x.into(), position.y.into()))
        };
        let hover = zone.clone();
        let body = div()
            .relative()
            .flex()
            .flex_1()
            .min_h_0()
            .child(
                gpui::canvas(
                    move |b, _, _| {
                        capture.set(Some(crate::ZoneRect {
                            left: b.origin.x.into(),
                            top: b.origin.y.into(),
                            width: b.size.width.into(),
                            height: b.size.height.into(),
                        }))
                    },
                    |_, _, _, _| {},
                )
                .absolute()
                .size_full(),
            )
            .child(self.render_group_body(group, is_focused, theme));
        #[cfg(feature = "gate")]
        let body = body.child(crate::gate_bounds::probe(format!("tab-body-{group_id}")));
        let body = body
            .on_mouse_move(
                cx.listener(move |this, event: &gpui::MouseMoveEvent, _, cx| {
                    if let Some(d) = this.drag.as_mut() {
                        if event.pressed_button != Some(MouseButton::Left) {
                            this.drag = None;
                            cx.notify();
                            return;
                        }
                        let next = hover(event.position);
                        if d.hover_group_id != Some(group_id) || d.hover_zone != next {
                            d.hover_group_id = Some(group_id);
                            d.hover_zone = next;
                            d.hover_insert_index = None;
                            cx.notify();
                        }
                    }
                }),
            )
            .on_mouse_up(
                MouseButton::Left,
                cx.listener(move |this, event: &gpui::MouseUpEvent, w, cx| {
                    if let (Some(d), Some(z)) = (this.drag.take(), zone(event.position)) {
                        this.commit_drop(d.source_group_id, d.tab_id, group_id, z, w, cx);
                        cx.notify();
                    }
                }),
            );

        let mut panel = div()
            .id(SharedString::from(format!("tab-group-{group_id}")))
            .relative()
            .flex()
            .flex_1()
            .size_full()
            .min_w_0()
            .min_h_0()
            .flex_col()
            .bg(theme.background())
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(move |this, _, _, cx| {
                    if this.layout.focused_group_id != group_id {
                        this.layout.focused_group_id = group_id;
                        cx.notify();
                    }
                }),
            )
            .child(strip)
            .child(body);

        if let Some(zone) = self
            .drag
            .as_ref()
            .filter(|d| d.hover_group_id == Some(group_id))
            .and_then(|d| d.hover_zone)
        {
            panel = panel.child(render_drop_overlay(zone, theme));
        }

        if overflow_open {
            let mut menu = DropdownMenu::new().width(210.0).label("Open tabs");
            for tab in &group.tabs {
                let mut item = MenuItem::new(tab.title.clone()).icon(tab_icon(tab.kind));
                if group.active_tab_id == Some(tab.id) {
                    item = item.highlighted(true);
                }
                menu = menu.item(item);
            }
            menu = menu
                .separator()
                .item(MenuItem::new("Split right").icon(LucideIcon::Columns2))
                .item(MenuItem::new("Split down").icon(LucideIcon::Rows2));
            panel = panel.child(
                div()
                    .absolute()
                    .right(px(8.0))
                    .top(px(theme.spacing().split_tab_strip_height + 4.0))
                    .child(menu.build(theme)),
            );
        }

        panel.into_any_element()
    }

    #[allow(clippy::too_many_arguments)]
    fn render_pill_tab(
        &self,
        group_id: GroupId,
        tab_index: usize,
        tab: &WorkbenchTab,
        active: bool,
        group_focused: bool,
        theme: &OrcaTheme,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let tab_id = tab.id;
        let bg = if active {
            if group_focused {
                theme.tab_active()
            } else {
                theme.tab_active_unfocused()
            }
        } else {
            gpui::transparent_black()
        };
        let fg = if active && group_focused {
            theme.foreground()
        } else {
            theme.muted_foreground()
        };
        let hover_bg = theme.tab_hover();

        let mut pill = div()
            .id(SharedString::from(format!("pill-tab-{group_id}-{tab_id}")))
            .flex()
            .h(px(theme.spacing().pill_height))
            .flex_shrink_0()
            .items_center()
            .gap(px(6.0))
            .px(px(9.0))
            .rounded(px(theme.radii().md))
            .bg(bg)
            .text_size(px(theme.styleguide.subtext_font_px))
            .font_weight(if active {
                FontWeight::MEDIUM
            } else {
                FontWeight::NORMAL
            })
            .text_color(fg)
            .cursor_pointer()
            .hover(move |s| s.bg(if active { bg } else { hover_bg }))
            .on_click(cx.listener(move |this, _, _, cx| {
                this.layout.focused_group_id = group_id;
                if let Some(group) = this.layout.groups.get_mut(&group_id) {
                    group.activate(tab_id);
                }
                cx.notify();
            }))
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(move |this, _, _, _| {
                    this.drag = Some(ActiveTabDrag {
                        source_group_id: group_id,
                        tab_id,
                        hover_group_id: Some(group_id),
                        hover_insert_index: Some(tab_index),
                        hover_zone: None,
                    });
                }),
            )
            .on_mouse_up(
                MouseButton::Left,
                cx.listener(move |this, _, _, cx| {
                    if let Some(drag) = this.drag.take()
                        && drag.source_group_id == group_id
                        && drag.tab_id != tab_id
                    {
                        this.layout.reorder_tab(group_id, drag.tab_id, tab_index);
                        cx.notify();
                    }
                }),
            )
            .child(icon(tab_icon(tab.kind), px(13.0), fg));

        if tab.pinned {
            pill = pill.child(icon(LucideIcon::Pin, px(10.0), theme.muted_foreground()));
        }

        pill = pill.child(div().truncate().max_w(px(140.0)).child(tab.title.clone()));

        if tab.dirty {
            pill = pill.child(
                div()
                    .size(px(6.0))
                    .rounded(px(999.0))
                    .bg(theme.muted_foreground()),
            );
        }
        if tab.has_activity {
            pill = pill.child(
                div()
                    .text_color(theme.status_warning_text())
                    .child(gpui::AppContext::new(cx, |_| crate::spinner::Spinner)),
            );
        }

        pill = pill.child({
            let close_id = format!("pill-close-{group_id}-{tab_id}");
            let el = div()
                .id(SharedString::from(close_id.clone()))
                .relative()
                .flex()
                .size(px(16.0))
                .items_center()
                .justify_center()
                .rounded(px(theme.radii().sm))
                .hover(move |s| s.bg(hover_bg))
                .on_click(cx.listener(move |this, _, _, cx| {
                    cx.stop_propagation();
                    if let Some(editor) = this.editors.get(&tab_id)
                        && editor.read(cx).dirty()
                    {
                        if let Some(group) = this.layout.groups.get_mut(&group_id) {
                            group.activate(tab_id);
                        }
                        editor.update(cx, |e, cx| {
                            e.closing = true;
                            cx.notify()
                        });
                    } else {
                        this.layout.close_tab(group_id, tab_id);
                        this.editors.remove(&tab_id);
                        this.custom_views.remove(&tab_id);
                    }
                    cx.notify();
                }))
                .child(icon(LucideIcon::X, px(11.0), theme.muted_foreground()));
            #[cfg(feature = "gate")]
            let el = el.child(crate::gate_bounds::probe(format!(
                "pill-close-{}",
                tab.title
            )));
            el
        });

        pill.into_any_element()
    }

    fn render_group_body(
        &self,
        group: &TabGroupState,
        is_focused: bool,
        theme: &OrcaTheme,
    ) -> AnyElement {
        let Some(active) = group.active_tab() else {
            return div()
                .flex()
                .flex_1()
                .items_center()
                .justify_center()
                .text_size(px(theme.styleguide.subtext_font_px))
                .text_color(theme.muted_foreground())
                .child("No open tabs")
                .into_any_element();
        };

        if let Some(custom) = self
            .remote
            .as_ref()
            .filter(|(id, _)| active.id == *id)
            .map(|(_, view)| view)
            .or_else(|| self.custom_views.get(&active.id))
        {
            return div()
                .flex()
                .flex_1()
                .size_full()
                .min_w_0()
                .min_h_0()
                .child(custom.clone())
                .into_any_element();
        }

        if active.kind == WorkbenchTabKind::Terminal
            && let Some(term_split) = self.terminal_views.get(&group.id)
        {
            return div()
                .flex()
                .flex_1()
                .size_full()
                .min_w_0()
                .min_h_0()
                .child(term_split.clone())
                .into_any_element();
        }

        let polarity = match active.kind {
            WorkbenchTabKind::Editor => PaneSurfacePolarity::Editor,
            _ => PaneSurfacePolarity::FollowApp,
        };
        let subtitle = match active.kind {
            WorkbenchTabKind::Terminal => "terminal · local",
            WorkbenchTabKind::Editor => "Editor",
            WorkbenchTabKind::Chat => "agent session",
            WorkbenchTabKind::Browser => "webview",
        };
        PaneCard::new(active.title.clone())
            .subtitle(subtitle)
            .leading_icon(tab_icon(active.kind))
            .focused(is_focused)
            .flush_edges(true)
            .polarity(polarity)
            .child(
                div()
                    .text_size(px(theme.fonts().chat_code.px))
                    .text_color(theme.muted_foreground())
                    .child(match active.kind {
                        WorkbenchTabKind::Editor => "Select a file in Files to start editing.",
                        WorkbenchTabKind::Terminal => "$ cargo test -p orca-workbench",
                        WorkbenchTabKind::Chat => "Agent ready.",
                        WorkbenchTabKind::Browser => "Browser pane placeholder",
                    }),
            )
            .build(theme)
    }
}

impl Render for TabGroupTreeView {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = OrcaTheme::from_app(cx);
        let has_split = self.layout.has_split_groups();
        let root = self.layout.root.clone();
        self.render_node(&root, has_split, &theme, cx)
    }
}

fn tab_icon(kind: WorkbenchTabKind) -> LucideIcon {
    match kind {
        WorkbenchTabKind::Terminal => LucideIcon::Terminal,
        WorkbenchTabKind::Editor => LucideIcon::Layers,
        WorkbenchTabKind::Chat => LucideIcon::Sparkles,
        WorkbenchTabKind::Browser => LucideIcon::Bell,
    }
}

fn render_drop_overlay(zone: TabDropZone, theme: &OrcaTheme) -> AnyElement {
    let overlay_bg = theme.ring().opacity(0.14);
    let overlay_border = theme.ring().opacity(0.55);
    let mut overlay = div()
        .absolute()
        .bg(overlay_bg)
        .border_1()
        .border_color(overlay_border)
        .rounded(px(theme.radii().sm));
    overlay = match zone {
        TabDropZone::Center => overlay.inset_2(),
        TabDropZone::Left => overlay.left_0().top_0().bottom_0().w(gpui::relative(0.5)),
        TabDropZone::Right => overlay.right_0().top_0().bottom_0().w(gpui::relative(0.5)),
        TabDropZone::Up => overlay.left_0().right_0().top_0().h(gpui::relative(0.5)),
        TabDropZone::Down => overlay.left_0().right_0().bottom_0().h(gpui::relative(0.5)),
    };
    overlay.into_any_element()
}
