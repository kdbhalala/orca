//! GPUI right sidebar hosting Explorer (virtualized `uniform_list`), Source Control
//! (`orca-git`), Ripgrep Search (`orca-fs::search`), and Ports (`orca-fs::ports`).
//! Folder workspaces hide git-only tabs and actions.

use std::path::PathBuf;
use std::rc::Rc;

use gpui::{
    AnyElement, AppContext as _, Context, Entity, FontWeight, InteractiveElement as _, IntoElement,
    ParentElement as _, Render, SharedString, StatefulInteractiveElement as _, Styled as _,
    UniformListScrollHandle, Window, div, px, uniform_list,
};
#[path = "control.rs"]
mod control;
#[path = "panel_tasks.rs"]
mod tasks;
use orca_git::parse::status::FileStatus;
use orca_ui::primitives::{Badge, BadgeVariant, Button, ButtonSize, ButtonVariant, InputDensity};
use orca_ui::{LucideIcon, OrcaTheme, TextField, TextFieldEvent, icon};

use crate::checks::ChecksPanel;
use crate::right_sidebar_state::{
    ExplorerModel, PortsModel, RightSidebarTab, SearchModel, SourceControlModel,
    status_badge_letter,
};

type ClickHandler = Box<dyn Fn(&gpui::ClickEvent, &mut Window, &mut gpui::App)>;
pub const RIGHT_SIDEBAR_WIDTH_PX: f32 = 296.0;
pub const EXPLORER_ROW_HEIGHT_PX: f32 = 24.0;

type OnReview = Rc<dyn Fn(Vec<(String, bool)>, &mut gpui::App)>;
pub type OnOpenFile = Rc<dyn Fn(PathBuf, &mut Window, &mut gpui::App)>;
pub type OnSourceControlAction = Rc<dyn Fn(ScAction, &mut Window, &mut gpui::App)>;

/// Action emitted by the Source Control panel UI.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ScAction {
    StageFile(String),
    UnstageFile(String),
    Ports,
    Search,
    Commit,
    Refresh,
}

/// Composed right sidebar panel view matching `RightSidebar.tsx`.
pub struct RightSidebarView {
    pub active_tab: RightSidebarTab,
    pub is_folder_workspace: bool,
    pub explorer: ExplorerModel,
    pub source_control: SourceControlModel,
    pub search: SearchModel,
    pub ports: PortsModel,
    pub(crate) remote: Option<tokio::sync::mpsc::UnboundedSender<crate::remote::Request>>,
    search_field: Option<Entity<TextField>>,
    commit_field: Option<Entity<TextField>>,
    field_subs: Vec<gpui::Subscription>,
    explorer_scroll: UniformListScrollHandle,
    pub(crate) on_review: Option<OnReview>,
    on_open_file: Option<OnOpenFile>,
    on_sc_action: Option<OnSourceControlAction>,
    pub(crate) checks: Option<Entity<ChecksPanel>>,
}

impl RightSidebarView {
    pub(crate) fn open_conflict(&self, path: &str, w: &mut Window, cx: &mut gpui::App) {
        if let Some(shell) = w.root::<crate::WorkbenchShell>().flatten() {
            // Deferred: the shell reads this panel, which may be mid-update.
            let path = path.to_owned();
            cx.defer(move |cx| shell.update(cx, |s, cx| s.review_conflict(path, cx)))
        }
    }
    pub(crate) fn stage(paths: Vec<String>, w: &mut Window, cx: &mut gpui::App) {
        if let Some(shell) = w.root::<crate::WorkbenchShell>().flatten() {
            cx.defer(move |cx| shell.update(cx, |s, cx| s.request_stage(paths, cx)))
        }
    }

    #[must_use]
    pub fn new(is_folder_workspace: bool) -> Self {
        let mut sc = SourceControlModel::default();
        sc.set_folder_workspace(is_folder_workspace);
        Self {
            active_tab: RightSidebarTab::Explorer,
            is_folder_workspace,
            explorer: ExplorerModel::new(),
            source_control: sc,
            search: SearchModel::default(),
            ports: PortsModel::default(),
            remote: None,
            search_field: None,
            commit_field: None,
            field_subs: Vec::new(),
            explorer_scroll: UniformListScrollHandle::new(),
            on_review: None,
            on_open_file: None,
            on_sc_action: None,
            checks: None,
        }
    }

    /// Demo fixture view for screenshots and benchmarks.
    #[must_use]
    pub fn demo(tab: RightSidebarTab, is_folder_workspace: bool) -> Self {
        let mut view = Self::new(is_folder_workspace);
        view.explorer = ExplorerModel::demo();
        if !is_folder_workspace {
            view.source_control = SourceControlModel::demo();
        }
        view.search = SearchModel::demo();
        view.ports = PortsModel::demo();
        view.active_tab = if is_folder_workspace && tab.is_git_only() {
            RightSidebarTab::Explorer
        } else {
            tab
        };
        view
    }

    pub fn set_on_open_file(&mut self, cb: OnOpenFile) {
        self.on_open_file = Some(cb);
    }

    pub fn set_on_source_control_action(&mut self, cb: OnSourceControlAction) {
        self.on_sc_action = Some(cb);
    }

    pub fn set_tab(&mut self, tab: RightSidebarTab, cx: &mut Context<Self>) {
        if self.is_folder_workspace && tab.is_git_only() {
            self.active_tab = RightSidebarTab::Explorer;
        } else {
            self.active_tab = tab;
            if tab == RightSidebarTab::SourceControl {
                self.run(ScAction::Refresh, cx);
            }
            if tab == RightSidebarTab::Ports {
                self.run(ScAction::Ports, cx);
            }
        }
        if let Some(checks) = &self.checks {
            let open = self.active_tab == RightSidebarTab::Checks;
            checks.update(cx, |panel, cx| panel.set_tab_open(open, cx));
        }
        cx.notify();
    }

    pub fn set_folder_workspace(&mut self, is_folder: bool, cx: &mut Context<Self>) {
        self.is_folder_workspace = is_folder;
        self.source_control.set_folder_workspace(is_folder);
        if is_folder && self.active_tab.is_git_only() {
            self.active_tab = RightSidebarTab::Explorer;
        }
        cx.notify();
    }

    pub fn set_root_path(&mut self, root: PathBuf, is_folder: bool, cx: &mut Context<Self>) {
        self.is_folder_workspace = is_folder;
        self.explorer.load_root(&root);
        self.search.root = Some(root);
        self.source_control.set_folder_workspace(is_folder);
        if is_folder && self.active_tab.is_git_only() {
            self.active_tab = RightSidebarTab::Explorer;
        }
        cx.notify();
    }

    fn ensure_fields(&mut self, cx: &mut Context<Self>) {
        if self.search_field.is_none() {
            let initial = self.search.query.clone();
            let field = cx.new(|cx| {
                TextField::new("Search files (ripgrep)", cx)
                    .with_value(initial)
                    .leading_icon(LucideIcon::Search)
                    .density(InputDensity::Compact)
            });
            let sub = cx.subscribe(&field, |this, _, event: &TextFieldEvent, cx| match event {
                TextFieldEvent::Changed(next) => {
                    this.search.query.clone_from(next);
                    cx.notify();
                }
                TextFieldEvent::Submit => {
                    this.run(ScAction::Search, cx);
                }
                TextFieldEvent::Cancel | TextFieldEvent::Focused => {}
            });
            self.search_field = Some(field);
            self.field_subs.push(sub);
        }
        if self.commit_field.is_none() {
            let initial = self.source_control.commit_message.clone();
            let field = cx.new(|cx| {
                TextField::new("Commit message", cx)
                    .with_value(initial)
                    .density(InputDensity::Compact)
            });
            let sub = cx.subscribe(&field, |this, _, event: &TextFieldEvent, cx| {
                if let TextFieldEvent::Changed(next) = event {
                    this.source_control.commit_message.clone_from(next);
                    cx.notify();
                }
            });
            self.commit_field = Some(field);
            self.field_subs.push(sub);
        }
    }

    pub(crate) fn sync_fields(&self, cx: &mut Context<Self>) {
        if let Some(field) = &self.search_field {
            let searching = self.search.searching;
            let q = self.search.query.clone();
            field.update(cx, |f, cx| {
                f.set_disabled(searching, cx);
                if f.value() != q {
                    f.set_value(&q, cx);
                }
            });
        }
        if let Some(field) = &self.commit_field {
            let busy = self.source_control.busy;
            let msg = self.source_control.commit_message.clone();
            field.update(cx, |f, cx| {
                f.set_disabled(busy, cx);
                if f.value() != msg {
                    f.set_value(&msg, cx);
                }
            });
        }
    }

    fn render_activity_bar(&self, theme: &OrcaTheme, cx: &mut Context<Self>) -> AnyElement {
        let tabs = RightSidebarTab::visible_for(self.is_folder_workspace);
        let mut strip = div()
            .flex()
            .w_full()
            .h(px(theme.spacing().split_tab_strip_height))
            .flex_shrink_0()
            .items_center()
            .gap(px(2.0))
            .px(px(6.0))
            .bg(theme.shell_frame())
            .border_b_1()
            .border_color(theme.sidebar_border());

        for &tab in tabs {
            if self.remote.is_some()
                && matches!(tab, RightSidebarTab::Ports | RightSidebarTab::Search)
            {
                continue;
            }
            let active = self.active_tab == tab;
            let hover_bg = theme.worktree_sidebar_accent();
            let fg = if active {
                theme.foreground()
            } else {
                theme.muted_foreground()
            };
            let bg = if active {
                theme.tab_active()
            } else {
                gpui::transparent_black()
            };
            let btn = div()
                .id(SharedString::from(format!("rsb-tab-{}", tab.label())))
                .relative()
                .flex()
                .h(px(theme.spacing().pill_height))
                .items_center()
                .gap(px(4.0))
                .px(px(6.0))
                .rounded(px(theme.radii().md))
                .bg(bg)
                .text_size(px(theme.fonts().xs2.px))
                .font_weight(if active {
                    FontWeight::MEDIUM
                } else {
                    FontWeight::NORMAL
                })
                .text_color(fg)
                .cursor_pointer()
                .hover(move |s| s.bg(if active { bg } else { hover_bg }))
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.set_tab(tab, cx);
                }))
                // Five labels do not fit beside five icons, so only the active tab has one.
                .children(active.then(|| icon(tab_icon(tab), px(13.0), fg)))
                .child(tab.label());
            #[cfg(feature = "gate")]
            let btn = btn.child(crate::gate_bounds::probe(format!(
                "rsb-tab-{}",
                tab.label()
            )));
            strip = strip.child(btn);
        }

        strip.into_any_element()
    }

    fn render_explorer(&self, theme: &OrcaTheme, cx: &mut Context<Self>) -> AnyElement {
        let header = div()
            .flex()
            .w_full()
            .h(px(30.0))
            .flex_shrink_0()
            .items_center()
            .justify_between()
            .px(px(10.0))
            .border_b_1()
            .border_color(theme.sidebar_border())
            .child(
                div()
                    .text_size(px(theme.fonts().xs2.px))
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(theme.muted_foreground())
                    .truncate()
                    .child(if self.explorer.root_label.is_empty() {
                        SharedString::from("FILES")
                    } else {
                        self.explorer.root_label.clone()
                    }),
            )
            .child(
                div()
                    .id("rsb-explorer-refresh")
                    .flex()
                    .size(px(22.0))
                    .items_center()
                    .justify_center()
                    .rounded(px(theme.radii().sm))
                    .cursor_pointer()
                    .hover({
                        let h = theme.worktree_sidebar_accent();
                        move |s| s.bg(h)
                    })
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.explorer.refresh();
                        cx.notify();
                    }))
                    .child(icon(
                        LucideIcon::RefreshCw,
                        px(12.0),
                        theme.muted_foreground(),
                    )),
            );

        let row_count = self.explorer.flat_rows.len();
        let list_el = if row_count == 0 {
            div()
                .flex()
                .flex_1()
                .items_center()
                .justify_center()
                .px(px(12.0))
                .text_size(px(theme.styleguide.subtext_font_px))
                .text_color(theme.muted_foreground())
                .child(
                    self.explorer
                        .error
                        .clone()
                        .unwrap_or_else(|| SharedString::from("No files loaded")),
                )
                .into_any_element()
        } else {
            let entity = cx.entity();
            let list_theme = theme.clone();
            let on_open = self.on_open_file.clone();
            uniform_list("rsb-explorer-list", row_count, move |range, _window, cx| {
                let view = entity.read(cx);
                range
                    .filter_map(|idx| view.explorer.flat_rows.get(idx))
                    .map(|row| {
                        let is_selected =
                            view.explorer.selected_path.as_deref() == Some(row.path.as_path());
                        let indent = 8.0 + (row.depth as f32) * 12.0;
                        let path_for_click = row.path.clone();
                        let is_dir = row.is_directory;
                        let entity_for_click = entity.clone();
                        let on_open_for_click = on_open.clone();
                        let hover_bg = list_theme.worktree_sidebar_accent();
                        let bg = if is_selected {
                            list_theme.worktree_sidebar_accent()
                        } else {
                            gpui::transparent_black()
                        };
                        let fg = if is_selected {
                            list_theme.foreground()
                        } else {
                            list_theme.worktree_sidebar_foreground()
                        };
                        let leading = if row.is_directory {
                            if row.expanded {
                                LucideIcon::ChevronDown
                            } else {
                                LucideIcon::ChevronRight
                            }
                        } else {
                            LucideIcon::Files
                        };
                        let entry_icon = if row.is_directory {
                            LucideIcon::Folder
                        } else {
                            LucideIcon::Files
                        };
                        let mut el = div()
                            .id(SharedString::from(format!("exp-{}", row.rel_path)))
                            .relative()
                            .flex()
                            .w_full()
                            .h(px(EXPLORER_ROW_HEIGHT_PX))
                            .items_center()
                            .gap(px(5.0))
                            .pl(px(indent))
                            .pr(px(8.0))
                            .rounded(px(list_theme.radii().sm))
                            .bg(bg)
                            .text_size(px(list_theme.styleguide.subtext_font_px))
                            .text_color(fg)
                            .cursor_pointer()
                            .hover(move |s| s.bg(hover_bg))
                            .on_click(move |_, window, cx| {
                                entity_for_click.update(cx, |this, cx| {
                                    this.explorer.select(path_for_click.clone());
                                    if is_dir {
                                        if let Some(tx) = &this.remote {
                                            let dir = path_for_click.to_string_lossy().to_string();
                                            let _ = tx.send(crate::remote::Request::Files(dir));
                                        } else {
                                            this.explorer.toggle_dir(&path_for_click);
                                        }
                                    }
                                    cx.notify();
                                });
                                if !is_dir && let Some(cb) = on_open_for_click.clone() {
                                    cb(path_for_click.clone(), window, cx);
                                }
                            });
                        #[cfg(feature = "gate")]
                        {
                            el = el
                                .child(crate::gate_bounds::probe(format!("exp-{}", row.rel_path)));
                        }
                        if row.is_directory {
                            el = el
                                .child(icon(leading, px(11.0), list_theme.muted_foreground()))
                                .child(icon(entry_icon, px(13.0), list_theme.muted_foreground()));
                        } else {
                            el = el.child(div().w(px(11.0)).flex_shrink_0()).child(icon(
                                entry_icon,
                                px(12.0),
                                list_theme.muted_foreground(),
                            ));
                        }
                        el.child(div().flex_1().truncate().child(row.name.clone()))
                    })
                    .collect::<Vec<_>>()
            })
            .track_scroll(&self.explorer_scroll)
            .flex_1()
            .size_full()
            .px(px(4.0))
            .py(px(4.0))
            .into_any_element()
        };

        div()
            .flex()
            .flex_col()
            .flex_1()
            .min_h_0()
            .w_full()
            .child(header)
            .child(list_el)
            .into_any_element()
    }

    fn render_search(&self, theme: &OrcaTheme, cx: &mut Context<Self>) -> AnyElement {
        let s = &self.search;
        let toggle_chip =
            |id: &'static str, label: &'static str, active: bool, cb: ClickHandler| {
                let bg = if active {
                    theme.tab_active()
                } else {
                    gpui::transparent_black()
                };
                let fg = if active {
                    theme.foreground()
                } else {
                    theme.muted_foreground()
                };
                div()
                    .id(id)
                    .px(px(6.0))
                    .py(px(2.0))
                    .rounded(px(theme.radii().sm))
                    .border_1()
                    .border_color(if active { theme.ring() } else { theme.border() })
                    .bg(bg)
                    .text_size(px(theme.fonts().xs2.px))
                    .text_color(fg)
                    .cursor_pointer()
                    .on_click(move |ev, w, cx| cb(ev, w, cx))
                    .child(label)
            };

        let controls = div()
            .flex()
            .flex_col()
            .gap(px(6.0))
            .p(px(8.0))
            .border_b_1()
            .border_color(theme.sidebar_border())
            .child(div().id("panel-input").children(self.search_field.clone()))
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(4.0))
                            .child(toggle_chip(
                                "rsb-search-case",
                                "Aa",
                                s.case_sensitive,
                                Box::new(cx.listener(|this, _, _, cx| {
                                    this.search.case_sensitive = !this.search.case_sensitive;
                                    cx.notify();
                                })),
                            ))
                            .child(toggle_chip(
                                "rsb-search-word",
                                "ab",
                                s.whole_word,
                                Box::new(cx.listener(|this, _, _, cx| {
                                    this.search.whole_word = !this.search.whole_word;
                                    cx.notify();
                                })),
                            ))
                            .child(toggle_chip(
                                "rsb-search-regex",
                                ".*",
                                s.use_regex,
                                Box::new(cx.listener(|this, _, _, cx| {
                                    this.search.use_regex = !this.search.use_regex;
                                    cx.notify();
                                })),
                            )),
                    )
                    .child(
                        div()
                            .text_size(px(theme.fonts().xs2.px))
                            .text_color(theme.muted_foreground())
                            .child(if s.truncated {
                                format!("{}+ matches", s.total_matches)
                            } else {
                                format!("{} matches", s.total_matches)
                            }),
                    ),
            );

        let mut results = div()
            .flex()
            .flex_col()
            .flex_1()
            .min_h_0()
            .overflow_hidden()
            .p(px(6.0))
            .gap(px(6.0));

        if let Some(err) = &s.error {
            results = results.child(
                div()
                    .text_size(px(theme.fonts().xs2.px))
                    .text_color(theme.destructive())
                    .child(err.clone()),
            );
        } else {
            for file in &s.files {
                results = results.child(
                    div()
                        .flex()
                        .flex_col()
                        .gap(px(2.0))
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .justify_between()
                                .gap(px(4.0))
                                .child(
                                    div()
                                        .truncate()
                                        .text_size(px(theme.fonts().xs2.px))
                                        .font_weight(FontWeight::MEDIUM)
                                        .text_color(theme.foreground())
                                        .child(file.relative_path.clone()),
                                )
                                .child(
                                    Badge::new(file.matches.len().to_string())
                                        .variant(BadgeVariant::CompactMuted)
                                        .build(theme),
                                ),
                        )
                        .children(file.matches.iter().take(4).map(|m| {
                            div()
                                .flex()
                                .gap(px(6.0))
                                .pl(px(8.0))
                                .text_size(px(theme.fonts().chat_code.px - 1.0))
                                .child(
                                    div()
                                        .text_color(theme.muted_foreground())
                                        .flex_shrink_0()
                                        .child(format!(":{}", m.line)),
                                )
                                .child(
                                    div()
                                        .truncate()
                                        .text_color(theme.worktree_sidebar_foreground())
                                        .child(m.line_content.clone()),
                                )
                        })),
                );
            }
        }

        div()
            .flex()
            .flex_col()
            .flex_1()
            .min_h_0()
            .w_full()
            .child(controls)
            .child(results)
            .into_any_element()
    }

    fn render_ports(&self, theme: &OrcaTheme) -> AnyElement {
        let header = div()
            .flex()
            .w_full()
            .h(px(30.0))
            .flex_shrink_0()
            .items_center()
            .justify_between()
            .px(px(10.0))
            .border_b_1()
            .border_color(theme.sidebar_border())
            .child(
                div()
                    .text_size(px(theme.fonts().xs2.px))
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(theme.muted_foreground())
                    .child("LISTENING PORTS"),
            )
            .child(
                Badge::new(self.ports.listeners.len().to_string())
                    .variant(BadgeVariant::CompactMuted)
                    .build(theme),
            );

        let mut list = div()
            .flex()
            .flex_col()
            .flex_1()
            .min_h_0()
            .p(px(6.0))
            .gap(px(4.0));

        if let Some(err) = &self.ports.error {
            list = list.child(
                div()
                    .text_size(px(theme.fonts().xs2.px))
                    .text_color(theme.destructive())
                    .child(err.clone()),
            );
        } else if self.ports.listeners.is_empty() {
            list = list.child(
                div()
                    .px(px(8.0))
                    .py(px(12.0))
                    .text_size(px(theme.styleguide.subtext_font_px))
                    .text_color(theme.muted_foreground())
                    .child("No active listening ports detected."),
            );
        } else {
            for listener in &self.ports.listeners {
                let port = listener.address.port();
                let addr = listener.address.to_string();
                let pid = listener.pid;
                list = list.child(
                    div()
                        .flex()
                        .items_center()
                        .justify_between()
                        .gap(px(8.0))
                        .px(px(8.0))
                        .py(px(6.0))
                        .rounded(px(theme.radii().sm))
                        .border_1()
                        .border_color(theme.border())
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .gap(px(6.0))
                                .child(
                                    div()
                                        .size(px(6.0))
                                        .rounded(px(999.0))
                                        .bg(theme.status_success()),
                                )
                                .child(
                                    div()
                                        .text_size(px(theme.styleguide.subtext_font_px))
                                        .font_weight(FontWeight::MEDIUM)
                                        .text_color(theme.foreground())
                                        .child(format!(":{port}")),
                                )
                                .child(
                                    div()
                                        .text_size(px(theme.fonts().xs2.px))
                                        .text_color(theme.muted_foreground())
                                        .child(addr),
                                ),
                        )
                        .child(
                            Badge::new(format!("pid {pid}"))
                                .variant(BadgeVariant::CompactMuted)
                                .build(theme),
                        ),
                );
            }
        }

        div()
            .flex()
            .flex_col()
            .flex_1()
            .min_h_0()
            .w_full()
            .child(header)
            .child(list)
            .into_any_element()
    }
}

impl Render for RightSidebarView {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.ensure_fields(cx);
        let theme = OrcaTheme::from_app(cx);
        let body = match self.active_tab {
            RightSidebarTab::Explorer => self.render_explorer(&theme, cx),
            RightSidebarTab::SourceControl => self.render_source_control(&theme, cx),
            RightSidebarTab::Search => self.render_search(&theme, cx),
            RightSidebarTab::Ports => self.render_ports(&theme),
            RightSidebarTab::Checks => match &self.checks {
                Some(checks) => checks.clone().into_any_element(),
                None => div().into_any_element(),
            },
        };

        div()
            .flex()
            .flex_col()
            .w(px(RIGHT_SIDEBAR_WIDTH_PX))
            .h_full()
            .flex_shrink_0()
            .bg(theme.shell_frame())
            .border_l_1()
            .border_color(theme.sidebar_border())
            .overflow_hidden()
            .child(self.render_activity_bar(&theme, cx))
            .child(body)
    }
}

const fn tab_icon(tab: RightSidebarTab) -> LucideIcon {
    match tab {
        RightSidebarTab::Explorer => LucideIcon::Files,
        RightSidebarTab::SourceControl => LucideIcon::GitBranch,
        RightSidebarTab::Search => LucideIcon::Search,
        RightSidebarTab::Ports => LucideIcon::Server,
        RightSidebarTab::Checks => LucideIcon::ListTodo,
    }
}
