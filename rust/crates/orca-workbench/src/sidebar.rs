//! Virtualized left sidebar (`uniform_list`) rendering hosts > projects > workspaces
//! with per-ID `WorkspaceRowView` entities so an agent-status tick repaints only that row.

use std::collections::HashMap;
use std::rc::Rc;

use gpui::{
    AnyElement, AppContext as _, Context, Entity, FontWeight, InteractiveElement as _, IntoElement,
    ParentElement as _, Render, SharedString, StatefulInteractiveElement as _, Styled as _,
    Subscription, UniformListScrollHandle, Window, div, px, uniform_list,
};
use orca_keymap::gpui_keymap::OpenSettings;
use orca_ui::icons::icon_sm;
use orca_ui::primitives::{Badge, BadgeVariant, Scrollbar, ScrollbarVariant};
use orca_ui::{LucideIcon, OrcaTheme, icon};

use crate::data_source::{AgentStatus, HostKind, WorkspaceEntryKind};
use crate::sidebar_state::{RowRenderStats, SidebarModel, SidebarRow, WorkspaceRowState};

/// Fixed row height so GPUI `uniform_list` lays out all rows in O(visible).
pub const SIDEBAR_ROW_HEIGHT_PX: f32 = 40.0;
pub const SIDEBAR_WIDTH_PX: f32 = 252.0;

/// Callback fired when a workspace row is clicked.
pub type OnSelectWorkspace = Rc<dyn Fn(SharedString, &mut Window, &mut gpui::App)>;
/// Callback fired when a workspace's remove button is clicked.
pub type OnRemoveWorkspace = Rc<dyn Fn(SharedString, &mut Window, &mut gpui::App)>;

/// Leaf view owning a subscription to ONE workspace's `Entity<WorkspaceRowState>`.
/// Updating any other workspace never notifies or repaints this view.
pub struct WorkspaceRowView {
    state: Entity<WorkspaceRowState>,
    stats: RowRenderStats,
    on_select: Option<OnSelectWorkspace>,
    on_remove: Option<OnRemoveWorkspace>,
    _subscription: Subscription,
}

impl WorkspaceRowView {
    #[must_use]
    pub fn new(
        state: Entity<WorkspaceRowState>,
        on_select: Option<OnSelectWorkspace>,
        cx: &mut Context<Self>,
    ) -> Self {
        Self::new_with_remove(state, on_select, None, cx)
    }

    #[must_use]
    pub fn new_with_remove(
        state: Entity<WorkspaceRowState>,
        on_select: Option<OnSelectWorkspace>,
        on_remove: Option<OnRemoveWorkspace>,
        cx: &mut Context<Self>,
    ) -> Self {
        let stats = RowRenderStats::default();
        let notify_stats = stats.clone();
        let subscription = cx.observe(&state, move |_, _, cx| {
            notify_stats.record_notify();
            cx.notify();
        });
        Self {
            state,
            stats,
            on_select,
            on_remove,
            _subscription: subscription,
        }
    }

    #[must_use]
    pub fn stats(&self) -> RowRenderStats {
        self.stats.clone()
    }
}

impl Render for WorkspaceRowView {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.stats.record_render();
        let theme = OrcaTheme::from_app(cx);
        let row_state = self.state.read(cx);
        let ws = row_state.record.clone();
        let selected = row_state.selected;
        let ws_id = ws.id.clone();

        let kind_icon = match ws.kind {
            WorkspaceEntryKind::GitWorktree => LucideIcon::GitBranch,
            WorkspaceEntryKind::Folder => LucideIcon::Folder,
            WorkspaceEntryKind::RemoteWorkspace => LucideIcon::Server,
            WorkspaceEntryKind::EphemeralVm => LucideIcon::Cpu,
        };

        let mut row = div()
            .id(SharedString::from(format!("ws-row-{ws_id}")))
            .relative()
            .flex()
            .w_full()
            .h(px(SIDEBAR_ROW_HEIGHT_PX))
            .items_center()
            .justify_between()
            .gap(px(6.0))
            .rounded(px(theme.radii().sm))
            .pl(px(26.0))
            .pr(px(8.0))
            .cursor_pointer();
        #[cfg(feature = "gate")]
        {
            row = row.child(crate::gate_bounds::probe(format!("ws-row-{ws_id}")));
        }

        if selected {
            row = row.bg(theme.worktree_sidebar_accent());
        } else {
            let hover_bg = theme.worktree_sidebar_accent();
            row = row.hover(move |s| s.bg(hover_bg));
        }

        if let Some(callback) = self.on_select.clone() {
            row = row.on_click(move |_, window, cx| {
                callback(ws_id.clone(), window, cx);
            });
        }

        let subtitle = match (&ws.branch, ws.kind) {
            (Some(branch), _) => branch.clone(),
            (None, WorkspaceEntryKind::Folder) => ws
                .path
                .clone()
                .unwrap_or_else(|| SharedString::from("plain folder")),
            (None, WorkspaceEntryKind::RemoteWorkspace) => SharedString::from("remote"),
            (None, WorkspaceEntryKind::EphemeralVm) => SharedString::from("ephemeral vm"),
            (None, WorkspaceEntryKind::GitWorktree) => SharedString::from("detached"),
        };

        let mut left = div()
            .flex()
            .flex_1()
            .min_w_0()
            .items_center()
            .gap(px(6.0))
            .child(icon(kind_icon, px(13.0), theme.muted_foreground()))
            .child(
                div()
                    .flex()
                    .flex_1()
                    .min_w_0()
                    .flex_col()
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(4.0))
                            .min_w_0()
                            .child(
                                div()
                                    .truncate()
                                    .text_size(px(theme.styleguide.sidebar_row_font_px))
                                    .font_weight(if selected {
                                        FontWeight::MEDIUM
                                    } else {
                                        FontWeight::NORMAL
                                    })
                                    .text_color(theme.worktree_sidebar_foreground())
                                    .child(ws.name.clone()),
                            )
                            .when_pin(ws.pinned, &theme),
                    )
                    .child(
                        div()
                            .truncate()
                            .text_size(px(theme.fonts().xs2.px))
                            .text_color(theme.muted_foreground())
                            .child(subtitle),
                    ),
            );

        if ws.kind.is_folder() {
            left = left.child(
                Badge::new("folder")
                    .variant(BadgeVariant::HostContext)
                    .build(&theme),
            );
        }

        let mut right = div().flex().flex_shrink_0().items_center().gap(px(5.0));

        if let Some(host_badge) = ws.host_kind.badge_label() {
            right = right.child(
                Badge::new(host_badge)
                    .variant(BadgeVariant::HostContext)
                    .build(&theme),
            );
        }

        match ws.agent_status {
            AgentStatus::Working { .. } => {
                right = right.child(
                    div()
                        .flex()
                        .w(px(12.0))
                        .items_center()
                        .justify_center()
                        .text_size(px(theme.fonts().xs2.px))
                        .text_color(theme.status_warning_text())
                        .child(cx.new(|_| crate::spinner::Spinner)),
                );
            }
            AgentStatus::NeedsAttention => {
                right = right.child(
                    div()
                        .size(px(6.0))
                        .rounded(px(999.0))
                        .bg(theme.status_warning()),
                );
            }
            AgentStatus::Failed => {
                right = right.child(
                    div()
                        .size(px(6.0))
                        .rounded(px(999.0))
                        .bg(theme.destructive()),
                );
            }
            AgentStatus::Idle => {}
        }

        if ws.unread_count > 0 {
            right = right.child(
                Badge::new(ws.unread_count.to_string())
                    .variant(BadgeVariant::CompactMuted)
                    .build(&theme),
            );
        }

        if let Some(on_remove) = self.on_remove.clone() {
            let remove_id = format!("ws-remove-{}", ws.id);
            let remove_ws_id = ws.id.clone();
            let hover_bg = theme.tab_hover();
            let el = div()
                .id(SharedString::from(remove_id.clone()))
                .relative()
                .flex()
                .size(px(16.0))
                .items_center()
                .justify_center()
                .rounded(px(theme.radii().sm))
                .cursor_pointer()
                .hover(move |s| s.bg(hover_bg))
                .on_click(move |_, window, cx| {
                    cx.stop_propagation();
                    on_remove(remove_ws_id.clone(), window, cx);
                })
                .child(icon(LucideIcon::X, px(11.0), theme.muted_foreground()));
            #[cfg(feature = "gate")]
            let el = el.child(crate::gate_bounds::probe(remove_id));
            right = right.child(el);
        }

        row.child(left).child(right)
    }
}

trait PinExt: Sized {
    fn when_pin(self, pinned: bool, theme: &OrcaTheme) -> Self;
}

impl PinExt for gpui::Div {
    fn when_pin(self, pinned: bool, theme: &OrcaTheme) -> Self {
        if pinned {
            self.child(icon(LucideIcon::Pin, px(10.0), theme.muted_foreground()))
        } else {
            self
        }
    }
}

/// Virtualized left sidebar view.
/// Observes ONLY `model.flat_rows` (structural tree changes), never individual
/// workspace status entities — so ticking one agent spinner leaves this view untouched.
pub struct LeftSidebarView {
    model: Entity<SidebarModel>,
    row_views: HashMap<SharedString, Entity<WorkspaceRowView>>,
    scroll_handle: UniformListScrollHandle,
    sidebar_stats: RowRenderStats,
    on_select: Option<OnSelectWorkspace>,
    on_remove: Option<OnRemoveWorkspace>,
    _flat_subscription: Subscription,
}

impl LeftSidebarView {
    #[must_use]
    pub fn new(
        model: Entity<SidebarModel>,
        on_select: Option<OnSelectWorkspace>,
        cx: &mut Context<Self>,
    ) -> Self {
        Self::new_with_remove(model, on_select, None, cx)
    }

    #[must_use]
    pub fn new_with_remove(
        model: Entity<SidebarModel>,
        on_select: Option<OnSelectWorkspace>,
        on_remove: Option<OnRemoveWorkspace>,
        cx: &mut Context<Self>,
    ) -> Self {
        let flat_rows = model.read(cx).flat_rows.clone();
        let sidebar_stats = RowRenderStats::default();
        let notify_stats = sidebar_stats.clone();
        let flat_subscription = cx.observe(&flat_rows, move |_, _, cx| {
            notify_stats.record_notify();
            cx.notify();
        });

        let mut row_views = HashMap::new();
        let ids_and_states: Vec<(SharedString, Entity<WorkspaceRowState>)> = model
            .read(cx)
            .row_states
            .iter()
            .map(|(id, e)| (id.clone(), e.clone()))
            .collect();
        for (id, state) in ids_and_states {
            let cb = on_select.clone();
            let rm = on_remove.clone();
            let view = cx.new(|cx| WorkspaceRowView::new_with_remove(state, cb, rm, cx));
            row_views.insert(id, view);
        }

        Self {
            model,
            row_views,
            scroll_handle: UniformListScrollHandle::new(),
            sidebar_stats,
            on_select,
            on_remove,
            _flat_subscription: flat_subscription,
        }
    }

    #[must_use]
    pub fn row_view(&self, workspace_id: &str) -> Option<Entity<WorkspaceRowView>> {
        self.row_views.get(workspace_id).cloned()
    }

    #[must_use]
    pub fn stats(&self) -> RowRenderStats {
        self.sidebar_stats.clone()
    }

    #[must_use]
    pub fn row_count(&self, cx: &gpui::App) -> usize {
        self.model.read(cx).flat_rows.read(cx).len()
    }

    fn render_host_header(
        &self,
        host: &HostHeaderProps,
        theme: &OrcaTheme,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let host_id = host.host_id.clone();
        let name = host.name.clone();
        let kind = host.kind;
        let connected = host.connected;
        let workspace_count = host.workspace_count;
        let collapsed = host.collapsed;
        let chevron = if collapsed {
            LucideIcon::ChevronRight
        } else {
            LucideIcon::ChevronDown
        };
        let host_icon = match kind {
            HostKind::Local => LucideIcon::Monitor,
            HostKind::Wsl => LucideIcon::Layers,
            HostKind::Ssh => LucideIcon::Server,
        };
        let model = self.model.clone();
        let hover_bg = theme.worktree_sidebar_accent();
        let row = div()
            .id(SharedString::from(format!("host-hdr-{host_id}")))
            .flex()
            .w_full()
            .h(px(SIDEBAR_ROW_HEIGHT_PX))
            .items_center()
            .justify_between()
            .gap(px(6.0))
            .rounded(px(theme.radii().sm))
            .px(px(6.0))
            .cursor_pointer()
            .hover(move |s| s.bg(hover_bg))
            .on_click(cx.listener(move |_, _, _, cx| {
                model.update(cx, |m, cx| m.toggle_host(&host_id, cx));
            }));

        let mut left = div()
            .flex()
            .min_w_0()
            .items_center()
            .gap(px(5.0))
            .child(icon(chevron, px(12.0), theme.muted_foreground()))
            .child(icon(host_icon, px(13.0), theme.muted_foreground()))
            .child(
                div()
                    .truncate()
                    .text_size(px(theme.styleguide.category_label_font_px))
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(theme.muted_foreground())
                    .child(name.to_uppercase()),
            );

        if let Some(badge) = kind.badge_label() {
            left = left.child(
                Badge::new(badge)
                    .variant(BadgeVariant::HostContext)
                    .build(theme),
            );
        }

        let status_dot = if connected {
            theme.status_success()
        } else {
            theme.destructive()
        };

        let right = div()
            .flex()
            .flex_shrink_0()
            .items_center()
            .gap(px(6.0))
            .child(div().size(px(6.0)).rounded(px(999.0)).bg(status_dot))
            .child(
                div()
                    .text_size(px(theme.fonts().xs2.px))
                    .text_color(theme.muted_foreground())
                    .child(workspace_count.to_string()),
            );

        row.child(left).child(right).into_any_element()
    }

    fn render_project_header(
        &self,
        project: &ProjectHeaderProps,
        theme: &OrcaTheme,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let host_id = project.host_id.clone();
        let project_id = project.project_id.clone();
        let name = project.name.clone();
        let workspace_count = project.workspace_count;
        let collapsed = project.collapsed;
        let chevron = if collapsed {
            LucideIcon::ChevronRight
        } else {
            LucideIcon::ChevronDown
        };
        let model = self.model.clone();
        let hover_bg = theme.worktree_sidebar_accent();
        div()
            .id(SharedString::from(format!(
                "proj-hdr-{host_id}-{project_id}"
            )))
            .flex()
            .w_full()
            .h(px(SIDEBAR_ROW_HEIGHT_PX))
            .items_center()
            .justify_between()
            .gap(px(6.0))
            .rounded(px(theme.radii().sm))
            .pl(px(14.0))
            .pr(px(8.0))
            .cursor_pointer()
            .hover(move |s| s.bg(hover_bg))
            .on_click(cx.listener(move |_, _, _, cx| {
                model.update(cx, |m, cx| m.toggle_project(&host_id, &project_id, cx));
            }))
            .child(
                div()
                    .flex()
                    .min_w_0()
                    .items_center()
                    .gap(px(5.0))
                    .child(icon(chevron, px(12.0), theme.muted_foreground()))
                    .child(
                        div()
                            .truncate()
                            .text_size(px(theme.styleguide.subtext_font_px))
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(theme.worktree_sidebar_foreground())
                            .child(name),
                    ),
            )
            .child(
                div()
                    .text_size(px(theme.fonts().xs2.px))
                    .text_color(theme.muted_foreground())
                    .child(workspace_count.to_string()),
            )
            .into_any_element()
    }
}

impl Render for LeftSidebarView {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.sidebar_stats.record_render();
        let theme = OrcaTheme::from_app(cx);
        let item_count = self.row_count(cx);

        let list = uniform_list(
            "workbench-sidebar-tree",
            item_count,
            cx.processor(move |this, range: std::ops::Range<usize>, _window, cx| {
                let theme = OrcaTheme::from_app(cx);
                let rows = this.model.read(cx).flat_rows.clone();
                let mut out = Vec::with_capacity(range.len());
                for idx in range {
                    let Some(row) = rows.read(cx).get(idx).cloned() else {
                        continue;
                    };
                    match &row {
                        SidebarRow::HostHeader {
                            host_id,
                            name,
                            kind,
                            connected,
                            workspace_count,
                            collapsed,
                        } => {
                            out.push(this.render_host_header(
                                &HostHeaderProps {
                                    host_id: host_id.clone(),
                                    name: name.clone(),
                                    kind: *kind,
                                    connected: *connected,
                                    workspace_count: *workspace_count,
                                    collapsed: *collapsed,
                                },
                                &theme,
                                cx,
                            ));
                        }
                        SidebarRow::ProjectHeader {
                            host_id,
                            project_id,
                            name,
                            workspace_count,
                            collapsed,
                        } => {
                            out.push(this.render_project_header(
                                &ProjectHeaderProps {
                                    host_id: host_id.clone(),
                                    project_id: project_id.clone(),
                                    name: name.clone(),
                                    workspace_count: *workspace_count,
                                    collapsed: *collapsed,
                                },
                                &theme,
                                cx,
                            ));
                        }
                        SidebarRow::Workspace { workspace_id } => {
                            if let Some(view) = this.row_views.get(workspace_id) {
                                out.push(view.clone().into_any_element());
                            } else if let Some(state) =
                                this.model.read(cx).row_entity(workspace_id.as_ref())
                            {
                                let cb = this.on_select.clone();
                                let rm = this.on_remove.clone();
                                let view = cx
                                    .new(|cx| WorkspaceRowView::new_with_remove(state, cb, rm, cx));
                                this.row_views.insert(workspace_id.clone(), view.clone());
                                out.push(view.into_any_element());
                            }
                        }
                    }
                }
                out
            }),
        )
        .track_scroll(&self.scroll_handle)
        .flex_1()
        .w_full()
        .px(px(6.0));

        div()
            .flex()
            .w(px(SIDEBAR_WIDTH_PX))
            .h_full()
            .flex_shrink_0()
            .bg(theme.shell_frame())
            .child(
                div()
                    .flex()
                    .flex_1()
                    .flex_col()
                    .min_w_0()
                    .h_full()
                    .py(px(4.0))
                    .child(
                        div()
                            .flex()
                            .h(px(28.0))
                            .flex_shrink_0()
                            .items_center()
                            .justify_between()
                            .px(px(12.0))
                            .child(
                                div()
                                    .text_size(px(theme.styleguide.category_label_font_px))
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(theme.muted_foreground())
                                    .child("WORKSPACES"),
                            )
                            .child(icon(LucideIcon::Plus, px(13.0), theme.muted_foreground())),
                    )
                    .child(list)
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .flex_shrink_0()
                            .border_t_1()
                            .border_color(theme.worktree_sidebar_section_divider())
                            .px(px(8.0))
                            .pt(px(6.0))
                            .pb(px(2.0))
                            .gap(px(2.0))
                            .child(footer_row(LucideIcon::Search, "Jump to…", &theme))
                            .child(
                                div()
                                    .id("sidebar-settings")
                                    .relative()
                                    .child(footer_row(LucideIcon::Settings, "Settings", &theme))
                                    .on_click(|_, window, cx| {
                                        window.dispatch_action(Box::new(OpenSettings), cx);
                                    }),
                            ),
                    ),
            )
            .child(
                div().flex().items_start().pt(px(6.0)).child(
                    Scrollbar::new(ScrollbarVariant::WorktreeSidebar)
                        .height(220.0)
                        .build(&theme),
                ),
            )
    }
}

struct HostHeaderProps {
    host_id: SharedString,
    name: SharedString,
    kind: HostKind,
    connected: bool,
    workspace_count: usize,
    collapsed: bool,
}

struct ProjectHeaderProps {
    host_id: SharedString,
    project_id: SharedString,
    name: SharedString,
    workspace_count: usize,
    collapsed: bool,
}

fn footer_row(kind: LucideIcon, label: &'static str, theme: &OrcaTheme) -> AnyElement {
    let hover_bg = theme.worktree_sidebar_accent();
    div()
        .flex()
        .h(px(28.0))
        .items_center()
        .gap(px(8.0))
        .rounded(px(theme.radii().sm))
        .px(px(8.0))
        .text_size(px(theme.styleguide.sidebar_row_font_px))
        .text_color(theme.muted_foreground())
        .cursor_pointer()
        .hover(move |s| s.bg(hover_bg))
        .child(icon_sm(kind, theme.muted_foreground()))
        .child(label)
        .into_any_element()
}
