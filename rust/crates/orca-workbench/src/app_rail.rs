//! App rail matching `src/renderer/src/components/app-rail/`:
//! - Fixed `APP_RAIL_WIDTH` (40px) when visible and docked; 0px when auto-hidden.
//! - Exact destination order: Workspaces, (Activity), Tasks, Automations, Artifacts,
//!   Skills, Plugins, Mobile, More/Customize, (RevealCurrent), Account.
//! - Pure overflow partitioning matching `app-rail-overflow.ts`.

use std::rc::Rc;

use gpui::{
    AnyElement, Context, InteractiveElement as _, IntoElement, ParentElement as _, Render,
    SharedString, StatefulInteractiveElement as _, Styled as _, Window, div, px,
};
use orca_keymap::gpui_keymap::OpenSettings;
use orca_ui::{LucideIcon, OrcaTheme, icon};

/// Matches `APP_RAIL_WIDTH` in `src/renderer/src/components/app-rail/app-rail-layout.ts`.
pub const APP_RAIL_WIDTH: f32 = 40.0;

/// Matches `APP_RAIL_SLOT_PX` in `src/renderer/src/components/app-rail/app-rail-overflow.ts`:
/// one rail button (28px) plus its 14px gap.
pub const APP_RAIL_SLOT_PX: f32 = 42.0;

/// Destinations below Workspaces in exact Electron rail order.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum RailDestination {
    Tasks,
    Automations,
    Artifacts,
    Skills,
    Plugins,
    Mobile,
}

impl RailDestination {
    pub const ALL: &'static [Self] = &[
        Self::Tasks,
        Self::Automations,
        Self::Artifacts,
        Self::Skills,
        Self::Plugins,
        Self::Mobile,
    ];

    #[must_use]
    pub const fn label(self) -> &'static str {
        match self {
            Self::Tasks => "Tasks",
            Self::Automations => "Automations",
            Self::Artifacts => "Artifacts",
            Self::Skills => "Skills",
            Self::Plugins => "Plugins",
            Self::Mobile => "Mobile",
        }
    }

    #[must_use]
    pub const fn icon(self) -> LucideIcon {
        match self {
            Self::Tasks => LucideIcon::ListTodo,
            Self::Automations => LucideIcon::CalendarClock,
            Self::Artifacts => LucideIcon::Files,
            Self::Skills => LucideIcon::BookOpen,
            Self::Plugins => LucideIcon::Blocks,
            Self::Mobile => LucideIcon::Smartphone,
        }
    }
}

/// Active item highlighted in the app rail.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum ActiveRailItem {
    #[default]
    Workspaces,
    Activity,
    Destination(RailDestination),
    Settings,
}

/// Overflow partition matching `partitionAppRail` in `app-rail-overflow.ts`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct AppRailPartition {
    pub shown_destinations: usize,
    /// When `true`, the `"…"` slot renders as More (folded items + Customize);
    /// when `false`, it renders as Customize alone.
    pub more: bool,
}

/// Whole slots that fit in the toolbar's content height (padding excluded).
#[must_use]
pub fn app_rail_slot_capacity(content_height_px: f32) -> usize {
    if !content_height_px.is_finite() || content_height_px <= 0.0 {
        return 0;
    }
    (content_height_px / APP_RAIL_SLOT_PX).floor() as usize
}

/// Fit Workspaces, the destinations, the `"…"` slot, and Account into `capacity` slots.
/// Workspaces, `"…"`, and Account always stay (minimum floor of 3).
#[must_use]
pub fn partition_app_rail(destination_count: usize, capacity: usize) -> AppRailPartition {
    if destination_count + 3 <= capacity {
        return AppRailPartition {
            shown_destinations: destination_count,
            more: false,
        };
    }
    let shown_destinations = destination_count.min(capacity.saturating_sub(3));
    AppRailPartition {
        shown_destinations,
        more: shown_destinations < destination_count,
    }
}

/// Configuration for the app rail state.
#[derive(Clone, Debug)]
pub struct AppRailConfig {
    pub visible: bool,
    pub auto_hide: bool,
    pub activity_inbox: bool,
    pub list_visible: bool,
    pub shown_destinations: Vec<RailDestination>,
    pub active: ActiveRailItem,
    pub available_height_px: f32,
}

impl Default for AppRailConfig {
    fn default() -> Self {
        Self {
            visible: true,
            auto_hide: false,
            activity_inbox: true,
            list_visible: true,
            shown_destinations: RailDestination::ALL.to_vec(),
            active: ActiveRailItem::Workspaces,
            available_height_px: 720.0,
        }
    }
}

impl AppRailConfig {
    /// Width the rail claims from the window layout.
    #[must_use]
    pub const fn layout_width(&self) -> f32 {
        if self.visible && !self.auto_hide {
            APP_RAIL_WIDTH
        } else {
            0.0
        }
    }
}

/// Callback invoked when a rail button is selected.
pub type OnRailSelect = Rc<dyn Fn(ActiveRailItem, &mut Window, &mut gpui::App)>;

/// Icon-only vertical app navigation rail matching Electron's `AppRail`.
pub struct AppRailView {
    pub config: AppRailConfig,
    more_open: bool,
    on_select: Option<OnRailSelect>,
}

impl AppRailView {
    #[must_use]
    pub fn new(config: AppRailConfig, on_select: Option<OnRailSelect>) -> Self {
        Self {
            config,
            more_open: false,
            on_select,
        }
    }

    pub fn set_active(&mut self, active: ActiveRailItem, cx: &mut Context<Self>) {
        self.config.active = active;
        cx.notify();
    }

    pub fn set_list_visible(&mut self, list_visible: bool, cx: &mut Context<Self>) {
        self.config.list_visible = list_visible;
        cx.notify();
    }

    pub fn set_available_height(&mut self, height_px: f32, cx: &mut Context<Self>) {
        self.config.available_height_px = height_px;
        cx.notify();
    }

    #[must_use]
    pub fn current_partition(&self) -> (Vec<RailDestination>, Vec<RailDestination>, bool) {
        let capacity = app_rail_slot_capacity(self.config.available_height_px);
        let workspaces_active = self.config.active == ActiveRailItem::Workspaces;
        let reveal_shown = workspaces_active && self.config.list_visible;
        let fixed_extra = usize::from(self.config.activity_inbox) + usize::from(reveal_shown);
        let partition = partition_app_rail(
            self.config.shown_destinations.len(),
            capacity.saturating_sub(fixed_extra),
        );
        let shown = self.config.shown_destinations[..partition.shown_destinations].to_vec();
        let folded = self.config.shown_destinations[partition.shown_destinations..].to_vec();
        (shown, folded, partition.more)
    }

    fn rail_button(
        &self,
        id: impl Into<SharedString>,
        icon_kind: LucideIcon,
        active: bool,
        target: Option<ActiveRailItem>,
        theme: &OrcaTheme,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let bg = if active {
            theme.worktree_sidebar_accent()
        } else {
            gpui::transparent_black()
        };
        let fg = if active {
            theme.foreground()
        } else {
            theme.muted_foreground()
        };
        let hover_bg = theme.worktree_sidebar_accent();
        let hover_fg = theme.foreground();
        let mut btn = div()
            .id(id.into())
            .flex()
            .size(px(28.0))
            .flex_shrink_0()
            .items_center()
            .justify_center()
            .rounded(px(theme.radii().md))
            .bg(bg)
            .text_color(fg)
            .cursor_pointer()
            .hover(move |s| s.bg(hover_bg).text_color(hover_fg))
            .child(icon(icon_kind, px(16.0), fg));

        if active {
            btn = btn.border_1().border_color(theme.sidebar_border());
        }

        if target == Some(ActiveRailItem::Settings) {
            // The shell owns the page and marks the rail while it is open.
            btn = btn.on_click(|_, window, cx| {
                window.dispatch_action(Box::new(OpenSettings), cx);
            });
        } else if let (Some(item), Some(cb)) = (target, self.on_select.clone()) {
            btn = btn.on_click(cx.listener(move |this, _, window, cx| {
                this.config.active = item;
                this.more_open = false;
                cb(item, window, cx);
                cx.notify();
            }));
        }

        btn.into_any_element()
    }
}

impl Render for AppRailView {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = OrcaTheme::from_app(cx);
        if self.config.layout_width() == 0.0 {
            return div().w(px(0.0)).h_full().into_any_element();
        }

        let (rail_destinations, folded_destinations, has_more) = self.current_partition();
        let workspaces_active = self.config.active == ActiveRailItem::Workspaces;
        let reveal_current_shown = workspaces_active && self.config.list_visible;
        let more_active = folded_destinations
            .iter()
            .any(|d| self.config.active == ActiveRailItem::Destination(*d));

        let mut top = div()
            .flex()
            .flex_col()
            .items_center()
            .gap(px(14.0))
            .child(self.rail_button(
                "rail-workspaces",
                LucideIcon::List,
                workspaces_active,
                Some(ActiveRailItem::Workspaces),
                &theme,
                cx,
            ));

        if self.config.activity_inbox {
            top = top.child(self.rail_button(
                "rail-activity",
                LucideIcon::Activity,
                self.config.active == ActiveRailItem::Activity,
                Some(ActiveRailItem::Activity),
                &theme,
                cx,
            ));
        }

        for dest in rail_destinations {
            top = top.child(self.rail_button(
                format!("rail-dest-{}", dest.label()),
                dest.icon(),
                self.config.active == ActiveRailItem::Destination(dest),
                Some(ActiveRailItem::Destination(dest)),
                &theme,
                cx,
            ));
        }

        let hover_bg = theme.worktree_sidebar_accent();
        let more_fg = if more_active {
            theme.foreground()
        } else {
            theme.muted_foreground()
        };
        let more_btn = div()
            .id(if has_more {
                "rail-more"
            } else {
                "rail-customize"
            })
            .flex()
            .size(px(28.0))
            .flex_shrink_0()
            .items_center()
            .justify_center()
            .rounded(px(theme.radii().md))
            .bg(if more_active {
                theme.worktree_sidebar_accent()
            } else {
                gpui::transparent_black()
            })
            .cursor_pointer()
            .hover(move |s| s.bg(hover_bg))
            .on_click(cx.listener(|this, _, _, cx| {
                this.more_open = !this.more_open;
                cx.notify();
            }))
            .child(icon(LucideIcon::MoreHorizontal, px(16.0), more_fg));
        top = top.child(more_btn);

        let mut bottom = div().flex().flex_col().items_center().gap(px(14.0));
        if reveal_current_shown {
            bottom = bottom.child(self.rail_button(
                "rail-reveal-current",
                LucideIcon::LocateFixed,
                false,
                None,
                &theme,
                cx,
            ));
        }
        bottom = bottom.child(self.rail_button(
            "rail-account",
            LucideIcon::User,
            self.config.active == ActiveRailItem::Settings,
            Some(ActiveRailItem::Settings),
            &theme,
            cx,
        ));

        div()
            .flex()
            .w(px(APP_RAIL_WIDTH))
            .h_full()
            .flex_shrink_0()
            .flex_col()
            .items_center()
            .justify_between()
            .py(px(8.0))
            .bg(theme.shell_frame())
            .border_r_1()
            .border_color(theme.worktree_sidebar_section_divider())
            .child(top)
            .child(bottom)
            .into_any_element()
    }
}
