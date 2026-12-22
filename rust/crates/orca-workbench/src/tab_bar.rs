//! GPUI pane-group tab bar + split group view:
//! - Pill tabs (`h-pill`, rounded-md, no underline) per `docs/STYLEGUIDE.md`
//! - Drag-to-reorder insertion indicator
//! - Drag-to-split drop-zone overlay forwarding splits into T15 `SplitTerminalView`
//! - Focus dimming (soft active pill + muted strip actions on unfocused groups)
//! - Overflow menu via `orca_ui::primitives::DropdownMenu`
//! - Close button, dirty dot, and pinned tab indicator

use std::collections::HashMap;
use std::path::PathBuf;

use gpui::{
    AnyElement, AnyView, Context, Entity, FontWeight, InteractiveElement as _, IntoElement,
    MouseButton, ParentElement as _, Render, SharedString, StatefulInteractiveElement as _,
    Styled as _, Window, div, px,
};
use orca_terminal_view::{SplitAxis, SplitTerminalView};
use orca_ui::primitives::{DropdownMenu, MenuItem, PaneCard, PaneSurfacePolarity};
use orca_ui::{LucideIcon, OrcaTheme, icon};

use crate::data_source::WorkspaceRecord;
use crate::tab_groups::{
    ActiveTabDrag, GroupId, GroupSplitNode, TabDropZone, TabGroupLayout, TabGroupState, TabId,
    WorkbenchTab, WorkbenchTabKind,
};
use crate::workspace_tabs::{
    OnNewTerminal, OnRequestCloseTab, OnSurfaceChanged, OnTabClosed, OnTerminalSession,
    OnWorkspaceRemoved, WorkspaceTabState,
};

/// Tab-group host view managing pill tab strips, drag state, overflow menus, and split groups.
pub struct TabGroupTreeView {
    pub layout: TabGroupLayout,
    pub drag: Option<ActiveTabDrag>,
    pub(crate) overflow_open_group: Option<GroupId>,
    pub(crate) new_tab_menu_group: Option<GroupId>,
    pub(crate) new_tab_agents: Option<Vec<crate::agents::InstalledAgent>>,
    pub(crate) new_tab_agents_gen: u64,
    pub(crate) terminal_views: HashMap<TabId, Entity<SplitTerminalView>>,
    pub(crate) editors: HashMap<TabId, Entity<orca_editor::Editor>>,
    pub(crate) custom_views: HashMap<TabId, AnyView>,
    pub(crate) agent_labels: HashMap<TabId, SharedString>,
    pub(crate) active_workspace: Option<SharedString>,
    pub(crate) active_workspace_record: Option<WorkspaceRecord>,
    pub(crate) active_workspace_path: Option<PathBuf>,
    pub(crate) active_workspace_is_folder: bool,
    pub(crate) active_missing_error: Option<SharedString>,
    pub(crate) active_remote_sender:
        Option<tokio::sync::mpsc::UnboundedSender<crate::remote::Request>>,
    pub(crate) active_remote_root_label: Option<SharedString>,
    pub(crate) workspace_states: HashMap<SharedString, WorkspaceTabState>,
    pub(crate) on_request_close_tab: Option<OnRequestCloseTab>,
    pub(crate) on_new_terminal: Option<OnNewTerminal>,
    pub(crate) on_terminal_session: Option<OnTerminalSession>,
    pub(crate) on_tab_closed: Option<OnTabClosed>,
    pub(crate) on_workspace_removed: Option<OnWorkspaceRemoved>,
    pub(crate) on_surface_changed: Option<OnSurfaceChanged>,
}

impl TabGroupTreeView {
    #[must_use]
    pub fn new(layout: TabGroupLayout) -> Self {
        Self {
            layout,
            drag: None,
            overflow_open_group: None,
            new_tab_menu_group: None,
            new_tab_agents: None,
            new_tab_agents_gen: 0,
            terminal_views: HashMap::new(),
            editors: HashMap::new(),
            custom_views: HashMap::new(),
            agent_labels: HashMap::new(),
            active_workspace: None,
            active_workspace_record: None,
            active_workspace_path: None,
            active_workspace_is_folder: false,
            active_missing_error: None,
            active_remote_sender: None,
            active_remote_root_label: None,
            workspace_states: HashMap::new(),
            on_request_close_tab: None,
            on_new_terminal: None,
            on_terminal_session: None,
            on_tab_closed: None,
            on_workspace_removed: None,
            on_surface_changed: None,
        }
    }

    /// Updates `has_activity` for a tab in either the active or a hidden workspace.
    /// Returns `true` only when the flag actually changed.
    pub fn set_tab_activity(&mut self, workspace_id: &str, tab_id: TabId, active: bool) -> bool {
        let layout = if self.active_workspace.as_deref() == Some(workspace_id) {
            &mut self.layout
        } else if let Some(state) = self.workspace_states.get_mut(workspace_id) {
            &mut state.layout
        } else {
            return false;
        };
        for group in layout.groups.values_mut() {
            if let Some(tab) = group.tabs.iter_mut().find(|t| t.id == tab_id) {
                if tab.has_activity == active {
                    return false;
                }
                tab.has_activity = active;
                return true;
            }
        }
        false
    }

    pub fn attach_terminal_view(
        &mut self,
        group_id: GroupId,
        split_view: Entity<SplitTerminalView>,
    ) {
        let tab_id = self
            .layout
            .groups
            .get(&group_id)
            .and_then(|g| g.active_tab_id)
            .or_else(|| {
                self.layout
                    .groups
                    .get(&group_id)
                    .and_then(|g| g.tabs.first().map(|t| t.id))
            })
            .unwrap_or(group_id);
        self.terminal_views.insert(tab_id, split_view);
    }

    pub fn attach_terminal_view_for_tab(
        &mut self,
        tab_id: TabId,
        split_view: Entity<SplitTerminalView>,
    ) {
        self.terminal_views.insert(tab_id, split_view);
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
            && let Some(split_view) = self.terminal_views.get(&tab_id).cloned()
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
            self.sync_terminal_visibility(cx);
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
        let new_tab_open = self.new_tab_menu_group == Some(group_id);
        let active_ws_id = self
            .active_workspace
            .clone()
            .unwrap_or_else(|| "local".into());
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
                    .child({
                        let id_str = format!("tab-new-{group_id}");
                        let el = div()
                            .id(SharedString::from(id_str.clone()))
                            .relative()
                            .flex()
                            .size(px(22.0))
                            .items_center()
                            .justify_center()
                            .rounded(px(theme.radii().sm))
                            .bg(if new_tab_open {
                                theme.tab_active()
                            } else {
                                gpui::transparent_black()
                            })
                            .cursor_pointer()
                            .hover(move |s| s.bg(hover_bg))
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.overflow_open_group = None;
                                if this.new_tab_menu_group == Some(group_id) {
                                    this.new_tab_menu_group = None;
                                } else {
                                    this.open_new_tab_menu(group_id, cx);
                                }
                                cx.notify();
                            }))
                            .child(icon(LucideIcon::Plus, px(13.0), theme.muted_foreground()));
                        #[cfg(feature = "gate")]
                        let el = el.child(crate::gate_bounds::probe(id_str));
                        el
                    })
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
                                let active_id = this
                                    .layout
                                    .groups
                                    .get(&group_id)
                                    .and_then(|g| g.active_tab_id);
                                if let Some(tid) = active_id
                                    && let Some(sv) = this.terminal_views.get(&tid).cloned()
                                {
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
                                            workspace_id: active_ws_id.clone(),
                                            title: "Split".into(),
                                            kind: WorkbenchTabKind::Terminal,
                                            dirty: false,
                                            pinned: false,
                                            has_activity: false,
                                        },
                                    );
                                }
                                this.sync_terminal_visibility(cx);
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
                                this.new_tab_menu_group = None;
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
            panel = panel.child(crate::workspace_tabs::render_drop_overlay(zone, theme));
        }

        if new_tab_open {
            panel = panel.child(self.render_new_tab_menu(group_id, theme, cx));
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
            .on_click(cx.listener(move |this, _, window, cx| {
                this.layout.focused_group_id = group_id;
                if let Some(group) = this.layout.groups.get_mut(&group_id) {
                    group.activate(tab_id);
                }
                this.sync_terminal_visibility(cx);
                this.focus_active_terminal(window, cx);
                if let Some(cb) = this.on_surface_changed.clone() {
                    cb(cx);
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
                .on_click(cx.listener(move |this, _, window, cx| {
                    cx.stop_propagation();
                    this.request_close_tab(group_id, tab_id, cx);
                    this.focus_active_terminal(window, cx);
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

        if let Some(custom) = self.custom_views.get(&active.id) {
            return div()
                .flex()
                .flex_1()
                .size_full()
                .min_w_0()
                .min_h_0()
                .child(custom.clone())
                .into_any_element();
        }

        if active.kind == WorkbenchTabKind::Terminal {
            if let Some(term_split) = self.terminal_views.get(&active.id) {
                return div()
                    .flex()
                    .flex_1()
                    .size_full()
                    .min_w_0()
                    .min_h_0()
                    .child(term_split.clone())
                    .into_any_element();
            }
            if let Some(err) = &self.active_missing_error {
                return self.render_missing_folder_card(
                    active.title.clone(),
                    err.clone(),
                    is_focused,
                    theme,
                );
            }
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
