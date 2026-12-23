//! Full Orca workbench shell (T74 slice 1):
//! header + app rail + virtualized left sidebar + tab groups + status bar.

use crate::checks::{ChecksPanel, Target};
use crate::right_sidebar::RightSidebarView;
use gpui::{InteractiveElement as _, StatefulInteractiveElement as _};
use std::rc::Rc;

use gpui::{
    AnyElement, App, AppContext as _, Context, Entity, FontWeight, IntoElement, ParentElement as _,
    Render, SharedString, Styled as _, Window, div, px,
};
use orca_keymap::gpui_keymap::OpenSettings;
use orca_terminal_view::SplitTerminalView;
use orca_ui::platform::traffic_light_pad;
use orca_ui::primitives::{Button, ButtonSize};
use orca_ui::{LucideIcon, OrcaTheme};

use crate::agent_status::{AgentStatusHub, TerminalBinding, spawn_status_drain};
use crate::app_rail::{ActiveRailItem, AppRailConfig, AppRailView};
use crate::data_source::WorkspaceDataSource;
use crate::sidebar::LeftSidebarView;
use crate::sidebar_state::SidebarModel;
use crate::status_bar::{StatusBarState, StatusBarView, UpdateStatus};
use crate::tab_bar::TabGroupTreeView;
use crate::tab_groups::TabGroupLayout;

/// Top-level workbench shell composing slice 1 components.
pub struct WorkbenchShell {
    pub catalog_path: Result<std::path::PathBuf, String>,
    pub keyboard: gpui::FocusHandle,
    pub sidebar_model: Entity<SidebarModel>,
    pub rail: Entity<AppRailView>,
    pub sidebar: Entity<LeftSidebarView>,
    pub tab_groups: Entity<TabGroupTreeView>,
    pub status_bar: Entity<StatusBarView>,
    pub right: Entity<RightSidebarView>,
    pub checks: Entity<ChecksPanel>,
    pub agent_status: AgentStatusHub,
    pub dialog: Option<crate::palette::Dialog>,
    pub confirm: Option<crate::confirm::ConfirmDialog>,
    pub scripts: crate::scripts::State,
    pub(crate) select: crate::sidebar::OnSelectWorkspace,
    sidebar_open: bool,
    zoom_factor: f32,
    _activation_sub: Option<gpui::Subscription>,
    pub settings: crate::settings::Settings,
}

impl WorkbenchShell {
    #[must_use]
    pub fn new(
        source: &dyn WorkspaceDataSource,
        tab_layout: TabGroupLayout,
        rail_config: AppRailConfig,
        cx: &mut Context<Self>,
    ) -> Self {
        let sidebar_model = cx.new(|cx| SidebarModel::from_source(source, cx));
        let initial_status = status_from_model(sidebar_model.read(cx), cx);
        let status_bar = cx.new(|_| StatusBarView::new(initial_status));

        let checks = cx.new(|_| ChecksPanel::default());
        let shell_for_merge = cx.entity().downgrade();
        checks.update(cx, |panel, _| {
            panel.on_merge = Some(Rc::new(move |review, method, warnings, cx| {
                let _ = shell_for_merge.update(cx, |shell, cx| {
                    shell.prompt_merge(review, method, warnings, cx);
                });
            }));
        });
        let shell_for_focus = cx.entity().downgrade();
        checks.update(cx, |panel, _| {
            panel.on_close_form = Some(Rc::new(move |target, window, cx| {
                let _ = shell_for_focus.update(cx, |shell, cx| {
                    shell.restore_focus(target, window, cx);
                });
            }));
        });
        let right = cx.new(|_| {
            let mut view = RightSidebarView::new(true);
            view.checks = Some(checks.clone());
            view
        });
        let checks_for_select = checks.clone();
        let tab_groups = cx.new(|_| TabGroupTreeView::new(tab_layout));
        let tabs = tab_groups.clone();
        let target = right.clone();
        let model_for_select = sidebar_model.clone();
        let status_for_select = status_bar.clone();
        let (mut agent_status, status_wake_rx) = AgentStatusHub::new();
        let drain_task = spawn_status_drain(status_wake_rx, cx.entity().downgrade(), cx);
        agent_status.set_drain_task(drain_task);
        let status_queue_maker = agent_status.sink_factory();
        let chat_status_maker = agent_status.sink_factory();

        let shell_for_select = cx.entity().downgrade();
        let on_select = Rc::new(
            move |ws_id: SharedString, window: &mut Window, cx: &mut App| {
                // Reselecting the active workspace is a no-op so SSH right-panel state stays intact.
                if model_for_select.read(cx).active_workspace_id.as_ref() == Some(&ws_id)
                    && tabs.read(cx).active_workspace.as_ref() == Some(&ws_id)
                {
                    return;
                }
                let next_status = model_for_select.update(cx, |model, cx| {
                    model.select_workspace(ws_id, cx);
                    status_from_model(model, cx)
                });
                let active = model_for_select.read(cx).active_workspace_record(cx);
                target.update(cx, |r, cx| {
                    *r = RightSidebarView::new(true);
                    r.checks = Some(checks_for_select.clone());
                    let next = active.as_ref().map(checks_target).unwrap_or_default();
                    checks_for_select.update(cx, |panel, cx| {
                        panel.set_tab_open(false, cx);
                        panel.set_target(next, cx);
                    });
                    if let Some(ws) = &active
                        && matches!(ws.host_kind, crate::HostKind::Local | crate::HostKind::Ssh)
                    {
                        let host =
                            (ws.host_kind == crate::HostKind::Ssh).then(|| ws.host_id.clone());
                        let workspace = ws.id.clone();
                        let tree = tabs.downgrade();
                        if let Some(path) = ws.path.clone() {
                            let tree = tree.clone();
                            let workspace = workspace.clone();
                            let host = host.clone();
                            let panel = target.downgrade();
                            r.on_review = Some(Rc::new(move |paths, cx| {
                                let _ = tree.update(cx, |t, cx| {
                                    t.review(
                                        workspace.clone(),
                                        path.to_string(),
                                        host.clone(),
                                        paths,
                                        panel.clone(),
                                        cx,
                                    )
                                });
                            }));
                        }
                        let root = ws.path.clone();
                        r.set_on_open_file(Rc::new(move |path, _, cx| {
                            let _ = tree.update(cx, |t, cx| {
                                t.open_file(path, workspace.clone(), root.clone(), host.clone(), cx)
                            });
                        }));
                    }
                    if let Some(ws) = &active
                        && ws.host_kind == crate::HostKind::Local
                        && let Some(path) = &ws.path
                    {
                        r.set_root_path(
                            std::path::PathBuf::from(path.as_ref()),
                            ws.kind.is_folder(),
                            cx,
                        );
                    }
                    cx.notify();
                });
                tabs.update(cx, |t, cx| {
                    t.switch_workspace(active.as_ref(), &target, window, cx);
                });
                status_for_select.update(cx, |sb, cx| sb.set_state(next_status, cx));
                let shell_ack = shell_for_select.clone();
                window.defer(cx, move |_, cx| {
                    let _ = shell_ack.update(cx, |shell, cx| {
                        shell.acknowledge_on_screen_attention(cx);
                    });
                });
            },
        );

        let shell_for_remove = cx.entity().downgrade();
        let on_remove = Rc::new(move |ws_id: SharedString, _w: &mut Window, cx: &mut App| {
            let _ = shell_for_remove.update(cx, |shell, cx| {
                shell.prompt_remove_workspace(ws_id, cx);
            });
        });

        let shell_for_close = cx.entity().downgrade();
        let shell_for_ws_removed = cx.entity().downgrade();
        let shell_for_surface = cx.entity().downgrade();
        let right_for_new = right.clone();
        let tabs_for_new = tab_groups.clone();
        tab_groups.update(cx, |tg, _| {
            tg.set_on_request_close_tab(Rc::new(move |pending, cx| {
                let _ = shell_for_close.update(cx, |shell, cx| {
                    shell.prompt_close_tab(pending, cx);
                });
            }));
            tg.set_on_new_terminal(Rc::new(move |group_id, window, cx| {
                let tabs = tabs_for_new.clone();
                let right = right_for_new.clone();
                window.defer(cx, move |window, cx| {
                    tabs.update(cx, |t, cx| {
                        t.open_new_terminal_tab(group_id, &right, window, cx);
                    });
                });
            }));
            tg.set_on_chat_status(Rc::new(move |workspace_id, tab_id| {
                chat_status_maker(TerminalBinding {
                    workspace_id,
                    tab_id,
                    pane_id: 1,
                })
            }));
            tg.set_on_terminal_session(Rc::new(move |session, ws_id, tab_id, pane_id| {
                session.set_status_sink(status_queue_maker(TerminalBinding {
                    workspace_id: ws_id,
                    tab_id,
                    pane_id,
                }));
            }));
            // Deferred: these fire from inside shell updates.
            tg.set_on_workspace_removed(Rc::new(move |ws_id, cx| {
                let shell = shell_for_ws_removed.clone();
                cx.defer(move |cx| {
                    let _ = shell.update(cx, |shell, cx| {
                        shell.clear_workspace_agent_status(ws_id.as_ref(), cx);
                    });
                });
            }));
            tg.set_on_surface_changed(Rc::new(move |cx| {
                let shell = shell_for_surface.clone();
                cx.defer(move |cx| {
                    let _ = shell.update(cx, |shell, cx| {
                        shell.acknowledge_on_screen_attention(cx);
                    });
                });
            }));
        });

        let sidebar = cx.new(|cx| {
            LeftSidebarView::new_with_remove(
                sidebar_model.clone(),
                Some(on_select.clone()),
                Some(on_remove),
                cx,
            )
        });
        let rail = cx.new(|_| AppRailView::new(rail_config, None));

        Self {
            catalog_path: crate::catalog::catalog_root(),
            keyboard: cx.focus_handle(),
            sidebar_model,
            rail,
            sidebar,
            tab_groups,
            status_bar,
            right,
            checks,
            agent_status,
            dialog: None,
            confirm: None,
            scripts: Default::default(),
            select: on_select,
            sidebar_open: true,
            zoom_factor: 1.0,
            _activation_sub: None,
            settings: Default::default(),
        }
    }

    /// Terminates every live terminal process tree across all workspaces before app exit.
    pub fn shutdown_all_terminals(&self, cx: &App) {
        self.tab_groups.read(cx).terminate_all_terminals(cx);
        orca_terminal_view::TerminalSession::finish_retirements();
        orca_terminal_view::TerminalSession::stop_hooks();
    }

    pub fn bind_window_activation(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let focused = window.is_window_active();
        self.agent_status.set_window_focused(focused);
        self.checks
            .update(cx, |panel, cx| panel.set_window_active(focused, cx));
        self._activation_sub = Some(cx.observe_window_activation(window, |shell, window, cx| {
            let active = window.is_window_active();
            shell.agent_status.set_window_focused(active);
            shell
                .checks
                .update(cx, |panel, cx| panel.set_window_active(active, cx));
            if active {
                shell.acknowledge_on_screen_attention(cx);
            }
        }));
    }

    pub fn set_notifier(&mut self, notifier: Option<Rc<orca_os::notifications::Notifier>>) {
        self.agent_status.set_notifier(notifier);
    }

    pub fn drain_agent_status(&mut self, cx: &mut Context<Self>) {
        self.agent_status.process_pending(
            &self.sidebar_model,
            &self.tab_groups,
            &self.status_bar,
            cx,
        );
        self.rearm_status_timer(cx);
        self.sync_keep_awake(cx);
    }

    /// One timer for freshness decay and quiet-window notifications; none while nothing is pending.
    fn rearm_status_timer(&mut self, cx: &mut Context<Self>) {
        let timer = self.agent_status.next_wake().map(|wait| {
            cx.spawn(async move |shell, cx| {
                cx.background_executor().timer(wait).await;
                let _ = shell.update(cx, |s, cx| {
                    s.agent_status
                        .on_timer(&s.sidebar_model, &s.tab_groups, &s.status_bar, cx);
                    s.rearm_status_timer(cx);
                    s.sync_keep_awake(cx);
                });
            })
        });
        self.agent_status.set_timer(timer);
    }

    pub fn acknowledge_on_screen_attention(&mut self, cx: &mut Context<Self>) {
        self.agent_status.acknowledge_on_screen(
            &self.sidebar_model,
            &self.tab_groups,
            &self.status_bar,
            cx,
        );
    }

    pub fn clear_workspace_agent_status(&mut self, workspace_id: &str, cx: &mut Context<Self>) {
        self.agent_status.clear_workspace(
            workspace_id,
            &self.sidebar_model,
            &self.tab_groups,
            &self.status_bar,
            cx,
        );
    }

    /// Binds and spawns the initial active workspace (if any) in its own directory.
    pub fn bind_initial_workspace(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let active = self.sidebar_model.read(cx).active_workspace_record(cx);
        if let Some(ws) = active {
            let right = self.right.clone();
            let next = checks_target(&ws);
            self.checks
                .update(cx, |panel, cx| panel.set_target(next, cx));
            if ws.host_kind == crate::HostKind::Local
                && let Some(path) = &ws.path
            {
                let workspace = ws.id.clone();
                let root = ws.path.clone();
                let tree = self.tab_groups.downgrade();
                let panel = right.downgrade();
                let review_path = path.to_string();
                right.update(cx, |r, cx| {
                    r.set_root_path(
                        std::path::PathBuf::from(path.as_ref()),
                        ws.kind.is_folder(),
                        cx,
                    );
                    let tree_r = tree.clone();
                    let ws_r = workspace.clone();
                    r.on_review = Some(Rc::new(move |paths, cx| {
                        let _ = tree_r.update(cx, |t, cx| {
                            t.review(
                                ws_r.clone(),
                                review_path.clone(),
                                None,
                                paths,
                                panel.clone(),
                                cx,
                            )
                        });
                    }));
                    r.set_on_open_file(Rc::new(move |p, _, cx| {
                        let _ = tree.update(cx, |t, cx| {
                            t.open_file(p, workspace.clone(), root.clone(), None, cx)
                        });
                    }));
                });
            }
            self.tab_groups.update(cx, |t, cx| {
                t.bind_initial_workspace(&ws, &right, window, cx);
            });
        }
    }

    pub fn attach_terminal_split(
        &mut self,
        group_id: u64,
        split: Entity<SplitTerminalView>,
        cx: &mut Context<Self>,
    ) {
        self.tab_groups.update(cx, |tg, cx| {
            tg.attach_terminal_view(group_id, split);
            cx.notify();
        });
    }

    /// Selects a workspace and tab, for a notification click. `false` if the workspace is gone; a
    /// closed tab still leaves its workspace selected.
    pub fn reveal(
        &mut self,
        workspace_id: &str,
        tab_id: Option<u64>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        if self
            .sidebar_model
            .read(cx)
            .row_entity(workspace_id)
            .is_none()
        {
            return false;
        }
        self.close_settings(window, cx);
        (self.select)(workspace_id.to_owned().into(), window, cx);
        if let Some(tab_id) = tab_id {
            self.tab_groups.update(cx, |tabs, cx| {
                let layout = &mut tabs.layout;
                let found = layout.groups.iter_mut().find_map(|(&group_id, group)| {
                    let owned = group
                        .tabs
                        .iter()
                        .any(|t| t.id == tab_id && t.workspace_id == workspace_id);
                    (owned && group.activate(tab_id)).then_some(group_id)
                });
                if let Some(group_id) = found {
                    layout.focused_group_id = group_id;
                    tabs.sync_terminal_visibility(cx);
                    cx.notify();
                }
            });
        }
        self.acknowledge_on_screen_attention(cx);
        cx.notify();
        true
    }

    /// Restores `target` if it is a leaf view (not the shell root), otherwise focuses the active terminal.
    pub(crate) fn restore_focus(
        &self,
        target: Option<gpui::FocusHandle>,
        window: &mut Window,
        cx: &mut App,
    ) {
        if let Some(handle) = target
            && handle != self.keyboard
        {
            window.focus(&handle, cx);
            return;
        }
        if let Some(term) = self.tab_groups.read(cx).active_terminal_view(cx) {
            let handle = gpui::Focusable::focus_handle(term.read(cx), cx);
            window.focus(&handle, cx);
        } else {
            window.focus(&self.keyboard, cx);
        }
    }

    pub fn set_sidebar_open(&mut self, open: bool, cx: &mut Context<Self>) {
        self.sidebar_open = open;
        self.rail.update(cx, |r, cx| r.set_list_visible(open, cx));
        cx.notify();
    }

    pub fn set_active_rail_item(&mut self, item: ActiveRailItem, cx: &mut Context<Self>) {
        self.rail.update(cx, |r, cx| r.set_active(item, cx));
    }

    pub fn set_update_status(&mut self, status: UpdateStatus, cx: &mut Context<Self>) {
        self.status_bar.update(cx, |sb, cx| {
            sb.state.update_status = status;
            cx.notify();
        });
    }

    fn render_header(&self, theme: &OrcaTheme, cx: &mut Context<Self>) -> AnyElement {
        let sp = theme.spacing();
        let tl_pad = traffic_light_pad(self.zoom_factor);

        let header = div()
            .flex()
            .w_full()
            .h(px(sp.app_header_height))
            .flex_shrink_0()
            .items_center()
            .justify_between()
            .bg(theme.shell_frame())
            .px(px(8.0))
            .gap(px(8.0));

        let mut left = div().flex().items_center().gap(px(8.0));
        if tl_pad > 0.0 {
            left = left.child(div().w(px(tl_pad)).h_full().flex_shrink_0());
        }
        left = left
            .child(
                Button::icon("wb-toggle-sidebar", LucideIcon::PanelLeft)
                    .size(ButtonSize::IconSm)
                    .build(theme),
            )
            .child(
                div()
                    .text_size(px(theme.styleguide.sidebar_row_font_px))
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(theme.worktree_sidebar_foreground())
                    .child("Orca"),
            );

        let theme_icon = if theme.is_dark() {
            LucideIcon::Sun
        } else {
            LucideIcon::Moon
        };

        let dark = theme.is_dark();
        let right = div()
            .flex()
            .items_center()
            .gap(px(4.0))
            .child({
                let el = div()
                    .id("add-workspace")
                    .relative()
                    .cursor_pointer()
                    .child(
                        Button::new("workspace-button", "+ Workspace")
                            .size(ButtonSize::Sm)
                            .variant(orca_ui::primitives::ButtonVariant::Outline)
                            .build(theme),
                    )
                    .on_click(cx.listener(|s, _, _, cx| s.open_dialog(true, cx)));
                #[cfg(feature = "gate")]
                let el = el.child(crate::gate_bounds::probe("add-workspace"));
                el
            })
            .child(
                div()
                    .id("jump")
                    .on_click(cx.listener(|s, _, _, cx| s.open_dialog(false, cx)))
                    .child(
                        Button::icon("wb-search", LucideIcon::Search)
                            .size(ButtonSize::IconSm)
                            .build(theme),
                    ),
            )
            .child(
                div()
                    .id("theme-toggle")
                    .on_click(cx.listener(move |s, _, window, cx| {
                        s.set_theme(!dark, window, cx);
                    }))
                    .child(
                        Button::icon("wb-theme", theme_icon)
                            .size(ButtonSize::IconSm)
                            .build(theme),
                    ),
            );

        header.child(left).child(right).into_any_element()
    }
}

impl Render for WorkbenchShell {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if let Some(
            crate::confirm::ConfirmDialog::Stage(_, _, focus)
            | crate::confirm::ConfirmDialog::Abort(_, _, _, focus),
        ) = &self.confirm
            && !focus.is_focused(window)
        {
            window.focus(focus, cx)
        }
        let theme = OrcaTheme::from_app(cx);

        let mut body = div().flex().flex_1().min_h_0().w_full().child(
            self.rail.clone().cached(
                gpui::StyleRefinement::default()
                    .w(px(self.rail.read(cx).config.layout_width()))
                    .h_full()
                    .flex_shrink_0(),
            ),
        );
        body = if self.settings.page.is_some() {
            body.child(self.settings_page(&theme, cx))
        } else {
            self.workspace_body(body, &theme)
        };

        let mut root = div()
            .flex()
            .flex_col()
            .size_full()
            .bg(theme.shell_frame())
            .text_color(theme.foreground());
        if let Some(family) = self.settings.ui_font.clone() {
            root = root.font_family(family);
        }
        root.child(self.render_header(&theme, cx))
            .child(body)
            .child(
                self.status_bar.clone().cached(
                    gpui::StyleRefinement::default()
                        .h(px(24.))
                        .w_full()
                        .flex_shrink_0(),
                ),
            )
            .track_focus(&self.keyboard)
            .capture_key_down(cx.listener(Self::key))
            .on_action(cx.listener(|shell, _: &OpenSettings, window, cx| {
                shell.open_settings(window, cx);
            }))
            .children(self.overlay(&theme, window, cx))
            .children(self.confirm_overlay(&theme, cx))
            .children(self.script_overlay(&theme, cx))
    }
}

impl WorkbenchShell {
    fn workspace_body(&self, mut body: gpui::Div, theme: &OrcaTheme) -> gpui::Div {
        let sp = theme.spacing();
        if self.sidebar_open {
            body = body.child(self.sidebar.clone());
        }

        let card = div()
            .flex()
            .flex_1()
            .min_w_0()
            .min_h_0()
            .rounded(px(theme.radii().shell_card))
            .border_1()
            .border_color(theme.sidebar_border())
            .overflow_hidden()
            .bg(theme.background())
            .child(
                self.tab_groups
                    .clone()
                    .cached(gpui::StyleRefinement::default().size_full()),
            );

        let center = div()
            .flex()
            .flex_1()
            .min_w_0()
            .min_h_0()
            .pr(px(sp.shell_card_inset))
            .pb(px(sp.shell_card_inset))
            .pl(if self.sidebar_open {
                px(0.0)
            } else {
                px(sp.shell_card_inset)
            })
            .child(card);
        body.child(center).child(
            self.right.clone().cached(
                gpui::StyleRefinement::default()
                    .w(px(crate::right_sidebar::RIGHT_SIDEBAR_WIDTH_PX))
                    .h_full()
                    .flex_shrink_0(),
            ),
        )
    }
}

fn checks_target(ws: &crate::data_source::WorkspaceRecord) -> Target {
    match (ws.host_kind, &ws.path) {
        _ if ws.kind.is_folder() => Target::Folder,
        (crate::HostKind::Ssh, _) => Target::Remote("SSH"),
        (crate::HostKind::Wsl, _) => Target::Remote("WSL"),
        (crate::HostKind::Local, Some(path)) => Target::Local(path.as_ref().into()),
        (crate::HostKind::Local, None) => Target::Folder,
    }
}

fn status_from_model(model: &SidebarModel, cx: &App) -> StatusBarState {
    let running_agents = model.running_agent_count();
    match model.active_workspace_record(cx) {
        Some(ws) => StatusBarState {
            host_kind: ws.host_kind,
            host_label: ws.host_kind.display_label().into(),
            is_folder_workspace: ws.kind.is_folder(),
            branch: ws.branch,
            git_summary: ws.git_summary,
            running_agents,
            background_tasks: 1,
            update_status: UpdateStatus::UpToDate,
        },
        None => StatusBarState {
            running_agents,
            ..StatusBarState::default()
        },
    }
}
