//! Orca desktop app shell chrome matching `docs/STYLEGUIDE.md`:
//! - `--shell-frame` shared by header row, left sidebar, right sidebar, and status bar
//! - macOS traffic-light gutter (`titlebar-traffic-light-pad`) keeping hit targets clear
//! - pill tabs (`h-pill`, rounded-md, no underline, unfocused group softer pill)
//! - rounded hairline workspace card (`--shell-card-radius`, `--sidebar-border`, `--shell-card-inset`)
//! - 1px `--split-divider` seams between groups
//! - flush no-workspace landing (not wrapped in a pane card)

use std::collections::HashMap;

use gpui::{
    AnyElement, AnyView, Context, FontWeight, IntoElement, ParentElement as _, Render,
    SharedString, Styled as _, Subscription, Window, div, px,
};

use crate::icons::{LucideIcon, icon, icon_sm};
use crate::platform::{PlatformKind, mod_key_label, shift_key_label, traffic_light_pad};
use crate::primitives::badge::{Badge, BadgeVariant};
use crate::primitives::button::{Button, ButtonSize, ButtonVariant};
use crate::primitives::pane_card::{PaneCard, PaneSurfacePolarity};
use crate::primitives::scrollbar::{Scrollbar, ScrollbarVariant};
use crate::primitives::shortcut::{ShortcutKeyCombo, ShortcutSize};
use crate::primitives::toast::ToastStack;
use crate::store::{AppStore, PaneItem, PaneKind, TabItem, WorkspaceItem, WorkspaceKind};
use crate::theme::OrcaTheme;

pub struct AppShell {
    show_toasts: bool,
    focused_group: bool,
    zoom_factor: f32,
    pane_views: HashMap<SharedString, AnyView>,
    _subscriptions: Vec<Subscription>,
}

impl AppShell {
    #[must_use]
    pub fn new() -> Self {
        Self {
            show_toasts: true,
            focused_group: true,
            zoom_factor: 1.0,
            pane_views: HashMap::new(),
            _subscriptions: Vec::new(),
        }
    }

    /// Creates an `AppShell` subscribed only to the store entities it reads (fine-grained updates).
    #[must_use]
    pub fn observed(cx: &mut Context<Self>) -> Self {
        let mut subscriptions = Vec::new();
        if let Some(store) = cx.try_global::<AppStore>() {
            let entities = (
                store.theme.clone(),
                store.workspace_order.clone(),
                store.tab_order.clone(),
                store.active_workspace_id.clone(),
                store.active_tab_id.clone(),
                store.sidebar_open.clone(),
                store.right_sidebar_open.clone(),
                store.toasts.clone(),
            );
            subscriptions.push(cx.observe(&entities.0, |_, _, cx| cx.notify()));
            subscriptions.push(cx.observe(&entities.1, |_, _, cx| cx.notify()));
            subscriptions.push(cx.observe(&entities.2, |_, _, cx| cx.notify()));
            subscriptions.push(cx.observe(&entities.3, |_, _, cx| cx.notify()));
            subscriptions.push(cx.observe(&entities.4, |_, _, cx| cx.notify()));
            subscriptions.push(cx.observe(&entities.5, |_, _, cx| cx.notify()));
            subscriptions.push(cx.observe(&entities.6, |_, _, cx| cx.notify()));
            subscriptions.push(cx.observe(&entities.7, |_, _, cx| cx.notify()));
        }
        Self {
            show_toasts: true,
            focused_group: true,
            zoom_factor: 1.0,
            pane_views: HashMap::new(),
            _subscriptions: subscriptions,
        }
    }

    /// Mounts a live GPUI view inside the named pane card (for example a GPU terminal pane).
    #[must_use]
    pub fn with_pane_view(mut self, pane_id: impl Into<SharedString>, view: AnyView) -> Self {
        self.pane_views.insert(pane_id.into(), view);
        self
    }

    pub fn set_pane_view(&mut self, pane_id: impl Into<SharedString>, view: AnyView) {
        self.pane_views.insert(pane_id.into(), view);
    }

    #[must_use]
    pub const fn show_toasts(mut self, show: bool) -> Self {
        self.show_toasts = show;
        self
    }

    #[must_use]
    pub const fn focused_group(mut self, focused: bool) -> Self {
        self.focused_group = focused;
        self
    }

    fn render_header(&self, theme: &OrcaTheme, cx: &Context<Self>) -> AnyElement {
        let store = cx.global::<AppStore>();
        let sp = theme.spacing();
        let tl_pad = traffic_light_pad(self.zoom_factor);

        let tab_order = store.tab_order.read(cx).clone();
        let active_tab = store.active_tab_id.read(cx).clone();

        let mut header = div()
            .flex()
            .w_full()
            .h(px(sp.app_header_height))
            .flex_shrink_0()
            .items_center()
            .bg(theme.shell_frame())
            .px(px(8.0))
            .gap(px(8.0));

        if tl_pad > 0.0 {
            header = header.child(div().w(px(tl_pad)).h_full().flex_shrink_0());
        }

        header = header
            .child(
                Button::icon("toggle-left-sidebar", LucideIcon::PanelLeft)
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

        // Pill tab strip seated cleanly in the shell frame.
        let mut strip = div()
            .flex()
            .flex_1()
            .min_w_0()
            .items_center()
            .gap(px(sp.tab_strip_gap))
            .pl(px(12.0));

        for tab_id in &tab_order {
            if let Some(tab_entity) = store.tab_entity(tab_id) {
                let tab = tab_entity.read(cx).clone();
                let is_active = active_tab.as_ref() == Some(tab_id);
                strip = strip.child(self.render_pill_tab(&tab, is_active, theme));
            }
        }
        strip = strip.child(
            Button::icon("new-tab", LucideIcon::Plus)
                .size(ButtonSize::IconXs)
                .build(theme),
        );

        let theme_icon = if theme.is_dark() {
            LucideIcon::Sun
        } else {
            LucideIcon::Moon
        };

        header
            .child(strip)
            .child(
                Button::icon("toggle-theme", theme_icon)
                    .size(ButtonSize::IconSm)
                    .build(theme),
            )
            .child(
                Button::icon("toggle-right-sidebar", LucideIcon::PanelRight)
                    .size(ButtonSize::IconSm)
                    .build(theme),
            )
            .into_any_element()
    }

    fn render_pill_tab(&self, tab: &TabItem, active: bool, theme: &OrcaTheme) -> AnyElement {
        let bg = if active {
            if self.focused_group {
                theme.tab_active()
            } else {
                theme.tab_active_unfocused()
            }
        } else {
            gpui::transparent_black()
        };
        let fg = if active {
            theme.foreground()
        } else {
            theme.muted_foreground()
        };
        let icon_kind = if tab.title.ends_with(".rs") {
            LucideIcon::Layers
        } else {
            LucideIcon::Terminal
        };
        let mut pill = div()
            .flex()
            .h(px(theme.spacing().pill_height))
            .flex_shrink_0()
            .items_center()
            .gap(px(6.0))
            .px(px(10.0))
            .rounded(px(theme.radii().sm))
            .bg(bg)
            .text_size(px(theme.styleguide.subtext_font_px))
            .font_weight(if active {
                FontWeight::MEDIUM
            } else {
                FontWeight::NORMAL
            })
            .text_color(fg)
            .child(icon(icon_kind, px(13.0), fg))
            .child(tab.title.clone());
        if tab.dirty {
            pill = pill.child(
                div()
                    .size(px(6.0))
                    .rounded(px(999.0))
                    .bg(theme.muted_foreground()),
            );
        }
        pill.child(icon(LucideIcon::X, px(11.0), theme.muted_foreground()))
            .into_any_element()
    }

    fn render_left_sidebar(&self, theme: &OrcaTheme, cx: &Context<Self>) -> AnyElement {
        let store = cx.global::<AppStore>();
        let order = store.workspace_order.read(cx).clone();
        let active_ws = store.active_workspace_id.read(cx).clone();

        let mut list = div()
            .flex()
            .flex_1()
            .flex_col()
            .min_h_0()
            .gap(px(2.0))
            .px(px(8.0));

        list = list.child(
            div()
                .flex()
                .items_center()
                .justify_between()
                .px(px(8.0))
                .py(px(4.0))
                .text_size(px(theme.styleguide.category_label_font_px))
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(theme.muted_foreground())
                .child("WORKSPACES")
                .child(icon(LucideIcon::Plus, px(12.0), theme.muted_foreground())),
        );

        if order.is_empty() {
            list = list.child(
                div()
                    .px(px(8.0))
                    .py(px(12.0))
                    .text_size(px(theme.styleguide.subtext_font_px))
                    .text_color(theme.muted_foreground())
                    .child("No workspaces open"),
            );
        } else {
            for id in &order {
                if let Some(ws_entity) = store.workspace_entity(id) {
                    let ws = ws_entity.read(cx).clone();
                    let is_current = active_ws.as_ref() == Some(id);
                    list = list.child(self.render_workspace_row(&ws, is_current, theme));
                }
            }
        }

        div()
            .flex()
            .w(px(244.0))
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
                    .py(px(6.0))
                    .child(list)
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .border_t_1()
                            .border_color(theme.worktree_sidebar_section_divider())
                            .px(px(8.0))
                            .pt(px(8.0))
                            .gap(px(2.0))
                            .child(sidebar_footer_item(LucideIcon::Search, "Jump to…", theme))
                            .child(sidebar_footer_item(LucideIcon::Settings, "Settings", theme)),
                    ),
            )
            .child(
                div().flex().items_start().pt(px(6.0)).child(
                    Scrollbar::new(ScrollbarVariant::WorktreeSidebar)
                        .height(220.0)
                        .build(theme),
                ),
            )
            .into_any_element()
    }

    fn render_workspace_row(
        &self,
        ws: &WorkspaceItem,
        is_current: bool,
        theme: &OrcaTheme,
    ) -> AnyElement {
        let icon_kind = match ws.kind {
            WorkspaceKind::GitWorktree => LucideIcon::GitBranch,
            WorkspaceKind::Folder => LucideIcon::Folder,
        };
        let mut row = div()
            .flex()
            .w_full()
            .flex_col()
            .gap(px(2.0))
            .rounded(px(theme.radii().sm))
            .px(px(8.0))
            .py(px(6.0));
        if is_current {
            row = row.bg(theme.worktree_sidebar_accent());
        }

        let mut top = div()
            .flex()
            .w_full()
            .items_center()
            .justify_between()
            .gap(px(6.0))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(6.0))
                    .min_w_0()
                    .child(icon(icon_kind, px(13.0), theme.muted_foreground()))
                    .child(
                        div()
                            .truncate()
                            .text_size(px(theme.styleguide.sidebar_row_font_px))
                            .font_weight(if is_current {
                                FontWeight::MEDIUM
                            } else {
                                FontWeight::NORMAL
                            })
                            .text_color(theme.worktree_sidebar_foreground())
                            .child(ws.name.clone()),
                    ),
            );

        if ws.unread_count > 0 {
            top = top.child(
                Badge::new(ws.unread_count.to_string())
                    .variant(BadgeVariant::CompactMuted)
                    .build(theme),
            );
        } else if ws.agent_working {
            top = top.child(
                div()
                    .size(px(6.0))
                    .rounded(px(999.0))
                    .bg(theme.status_warning()),
            );
        }

        let mut meta = div()
            .flex()
            .items_center()
            .gap(px(6.0))
            .pl(px(19.0))
            .text_size(px(theme.fonts().xs2.px))
            .text_color(theme.muted_foreground())
            .child(div().truncate().child(match &ws.branch {
                Some(branch) => branch.clone(),
                None => "folder workspace".into(),
            }));

        if ws.host != crate::store::WorkspaceHostKind::Local {
            meta = meta.child(
                Badge::new(ws.host.label())
                    .variant(BadgeVariant::HostContext)
                    .build(theme),
            );
        }

        row.child(top).child(meta).into_any_element()
    }

    fn render_right_sidebar(&self, theme: &OrcaTheme) -> AnyElement {
        div()
            .flex()
            .w(px(236.0))
            .h_full()
            .flex_shrink_0()
            .flex_col()
            .bg(theme.shell_frame())
            .border_l_1()
            .border_color(theme.split_divider())
            .p(px(12.0))
            .gap(px(10.0))
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .text_size(px(theme.styleguide.category_label_font_px))
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(theme.muted_foreground())
                    .child("INSPECTOR")
                    .child(
                        Badge::new("3 files")
                            .variant(BadgeVariant::CompactOutline)
                            .build(theme),
                    ),
            )
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(6.0))
                    .text_size(px(theme.styleguide.subtext_font_px))
                    .child(diff_row("M", "shell.rs", theme.git_modified(), theme))
                    .child(diff_row("A", "button.rs", theme.git_added(), theme))
                    .child(diff_row("A", "theme.rs", theme.git_added(), theme)),
            )
            .into_any_element()
    }

    fn render_workspace_content(&self, theme: &OrcaTheme, cx: &Context<Self>) -> AnyElement {
        let store = cx.global::<AppStore>();
        let active_ws = store.active_workspace_id.read(cx).clone();
        let active_tab = store.active_tab_id.read(cx).clone();

        // Full no-workspace landing sits flush inside the rounded shell card (no pane card).
        if active_ws.is_none() {
            return div()
                .flex()
                .flex_1()
                .size_full()
                .flex_col()
                .items_center()
                .justify_center()
                .gap(px(12.0))
                .bg(theme.background())
                .child(icon(LucideIcon::Layers, px(28.0), theme.muted_foreground()))
                .child(
                    div()
                        .text_size(px(theme.styleguide.settings_heading_font_px))
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(theme.foreground())
                        .child("Open a workspace"),
                )
                .child(
                    div()
                        .text_size(px(theme.styleguide.subtext_font_px))
                        .text_color(theme.muted_foreground())
                        .child("Create a git worktree or open a plain folder to start."),
                )
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(8.0))
                        .pt(px(4.0))
                        .child(
                            Button::new("landing-open", "New workspace")
                                .variant(ButtonVariant::Default)
                                .size(ButtonSize::Sm)
                                .leading_icon(LucideIcon::Plus)
                                .build(theme),
                        )
                        .child(
                            Button::new("landing-jump", "Quick jump")
                                .variant(ButtonVariant::Outline)
                                .size(ButtonSize::Sm)
                                .trailing(
                                    ShortcutKeyCombo::new([mod_key_label(), "J"])
                                        .platform(PlatformKind::current())
                                        .size(ShortcutSize::Compact)
                                        .build(theme),
                                )
                                .build(theme),
                        ),
                )
                .into_any_element();
        }

        let primary_pane = active_tab
            .as_deref()
            .and_then(|id| store.tab_entity(id))
            .and_then(|tab| store.pane_entity(&tab.read(cx).pane_id))
            .map(|p| p.read(cx).clone());

        let secondary_pane = store.pane_entity("pane-editor").map(|p| p.read(cx).clone());

        let mut split = div()
            .flex()
            .flex_1()
            .size_full()
            .min_w_0()
            .min_h_0()
            .bg(theme.app_canvas());

        if let Some(pane) = primary_pane {
            let embedded = self.pane_views.get(&pane.id);
            split = split.child(
                div()
                    .flex()
                    .flex_1()
                    .min_w_0()
                    .child(render_pane_card(&pane, embedded, theme)),
            );
        }

        if let Some(editor) = secondary_pane {
            let embedded = self.pane_views.get(&editor.id);
            split = split
                .child(div().w(px(1.0)).h_full().bg(theme.split_divider()))
                .child(
                    div()
                        .flex()
                        .flex_1()
                        .min_w_0()
                        .child(render_pane_card(&editor, embedded, theme)),
                );
        }

        split.into_any_element()
    }

    fn render_status_bar(&self, theme: &OrcaTheme, cx: &Context<Self>) -> AnyElement {
        let store = cx.global::<AppStore>();
        let active_ws = store
            .active_workspace_id
            .read(cx)
            .as_deref()
            .and_then(|id| store.workspace_entity(id))
            .map(|e| e.read(cx).clone());

        let left_label = match active_ws {
            Some(ws) => format!(
                "{} · {}",
                ws.host.label(),
                ws.branch.as_deref().unwrap_or("folder")
            ),
            None => "Ready · No workspace".to_owned(),
        };

        div()
            .flex()
            .w_full()
            .h(px(24.0))
            .flex_shrink_0()
            .items_center()
            .justify_between()
            .px(px(12.0))
            .bg(theme.shell_frame())
            .text_size(px(theme.fonts().xs2.px))
            .text_color(theme.muted_foreground())
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(8.0))
                    .child(icon(
                        LucideIcon::Terminal,
                        px(12.0),
                        theme.muted_foreground(),
                    ))
                    .child(left_label),
            )
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(8.0))
                    .child(format!(
                        "{}{}P Commands",
                        mod_key_label(),
                        shift_key_label()
                    ))
                    .child("GPUI"),
            )
            .into_any_element()
    }
}

impl Default for AppShell {
    fn default() -> Self {
        Self::new()
    }
}

impl Render for AppShell {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = OrcaTheme::from_app(cx);
        let store = cx.global::<AppStore>();
        let sidebar_open = *store.sidebar_open.read(cx);
        let right_open = *store.right_sidebar_open.read(cx);
        let toasts = store.toasts.read(cx).clone();
        let sp = theme.spacing();

        let mut body = div().flex().flex_1().min_h_0().w_full();
        if sidebar_open {
            body = body.child(self.render_left_sidebar(&theme, cx));
        }

        // Rounded hairline workspace card seated on `--shell-frame`.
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
            .child(self.render_workspace_content(&theme, cx));

        let mut center_wrap = div()
            .flex()
            .flex_1()
            .min_w_0()
            .min_h_0()
            .pb(px(sp.shell_card_inset))
            .pr(if right_open {
                px(0.0)
            } else {
                px(sp.shell_card_inset)
            })
            .pl(if sidebar_open {
                px(0.0)
            } else {
                px(sp.shell_card_inset)
            })
            .child(card);

        if right_open {
            center_wrap = center_wrap.pr(px(sp.shell_card_inset));
        }

        body = body.child(center_wrap);
        if right_open {
            body = body.child(self.render_right_sidebar(&theme));
        }

        let mut root = div()
            .relative()
            .flex()
            .flex_col()
            .size_full()
            .bg(theme.shell_frame())
            .text_color(theme.foreground())
            .child(self.render_header(&theme, cx))
            .child(body)
            .child(self.render_status_bar(&theme, cx));

        if self.show_toasts && !toasts.is_empty() {
            root = root.child(
                div()
                    .absolute()
                    .right(px(14.0))
                    .bottom(px(32.0))
                    .child(ToastStack::new(&toasts).build(&theme)),
            );
        }

        root
    }
}

fn render_pane_card(pane: &PaneItem, embedded: Option<&AnyView>, theme: &OrcaTheme) -> AnyElement {
    let icon_kind = match pane.kind {
        PaneKind::Terminal => LucideIcon::Terminal,
        PaneKind::Editor => LucideIcon::Layers,
        PaneKind::Chat => LucideIcon::Sparkles,
        PaneKind::Browser => LucideIcon::Bell,
    };
    let polarity = match pane.kind {
        PaneKind::Editor => PaneSurfacePolarity::Editor,
        _ => PaneSurfacePolarity::FollowApp,
    };
    let mut card = PaneCard::new(pane.title.clone())
        .subtitle(pane.subtitle.clone())
        .leading_icon(icon_kind)
        .focused(pane.focused)
        .flush_edges(true)
        .polarity(polarity);
    if let Some(view) = embedded {
        card = card.flush_content(true).child(
            div()
                .flex()
                .flex_1()
                .size_full()
                .min_w_0()
                .min_h_0()
                .child(view.clone()),
        );
    } else {
        for line in &pane.lines {
            card = card.child(
                div()
                    .text_size(px(theme.fonts().chat_code.px))
                    .text_color(if pane.focused {
                        theme.foreground()
                    } else {
                        theme.muted_foreground()
                    })
                    .child(line.clone()),
            );
        }
    }
    card.build(theme)
}

fn sidebar_footer_item(kind: LucideIcon, label: &'static str, theme: &OrcaTheme) -> AnyElement {
    div()
        .flex()
        .h(px(28.0))
        .items_center()
        .gap(px(8.0))
        .rounded(px(theme.radii().sm))
        .px(px(8.0))
        .text_size(px(theme.styleguide.sidebar_row_font_px))
        .text_color(theme.muted_foreground())
        .child(icon_sm(kind, theme.muted_foreground()))
        .child(label)
        .into_any_element()
}

fn diff_row(
    code: &'static str,
    file: &'static str,
    color: gpui::Hsla,
    theme: &OrcaTheme,
) -> AnyElement {
    div()
        .flex()
        .items_center()
        .justify_between()
        .rounded(px(theme.radii().sm))
        .px(px(6.0))
        .py(px(3.0))
        .child(
            div()
                .flex()
                .items_center()
                .gap(px(8.0))
                .child(
                    div()
                        .text_color(color)
                        .font_weight(FontWeight::SEMIBOLD)
                        .child(code),
                )
                .child(div().text_color(theme.foreground()).child(file)),
        )
        .into_any_element()
}
