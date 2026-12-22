//! Native GPUI application menu builder matching `src/main/menu/register-app-menu.ts`
//! and throttled dynamic rebuild scheduling (`app-menu-rebuild-scheduler.ts`).

use std::time::{Duration, Instant};

use gpui::{App, Menu, MenuItem, OsAction, SystemMenuType};

use crate::gpui_keymap::{
    About, BringAllToFront, CheckForUpdates, Copy, Cut, ExploreOrca, FocusMainWindow, ForceReload,
    GettingStarted, Hide, HideOthers, MinimizeWindow, MoveBackToMainWindow, MoveTabToNewWindow,
    MoveWorkspaceToNewWindow, OpenSettings, OpenWorktreePalette, Paste, Quit, QuitCompletely, Redo,
    Reload, ReportCrash, ResetSize, SelectAll, ShowAll, ToggleAutomationsButton, ToggleDevTools,
    ToggleFullScreen, ToggleLeftSidebar, ToggleMobileButton, ToggleRightSidebar, ToggleStatusBar,
    ToggleTasksButton, ToggleTitlebarAppName, Undo, ZoomIn, ZoomOut, ZoomWindow,
};
use crate::types::Platform;

pub const DEFAULT_MENU_REBUILD_THROTTLE: Duration = Duration::from_millis(16);

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AppearanceMenuState {
    pub show_tasks_button: bool,
    pub show_automations_button: bool,
    pub show_mobile_button: bool,
    pub show_titlebar_app_name: bool,
    pub status_bar_visible: bool,
}

impl Default for AppearanceMenuState {
    fn default() -> Self {
        Self {
            show_tasks_button: true,
            show_automations_button: true,
            show_mobile_button: true,
            show_titlebar_app_name: true,
            status_bar_visible: true,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct WindowMenuItemState {
    pub window_key: String,
    pub label: String,
    pub checked: bool,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct WindowMenuState {
    pub can_move_workspace_to_new_window: bool,
    pub can_move_tab_to_new_window: bool,
    pub can_move_back_to_main_window: bool,
    pub main_window_focused: bool,
    pub secondary_windows: Vec<WindowMenuItemState>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AppMenuConfig {
    pub app_name: String,
    pub check_for_updates_enabled: bool,
    pub offer_quit_completely: bool,
    pub appearance: AppearanceMenuState,
    pub window: WindowMenuState,
}

impl Default for AppMenuConfig {
    fn default() -> Self {
        Self {
            app_name: "Orca".to_owned(),
            check_for_updates_enabled: true,
            offer_quit_completely: true,
            appearance: AppearanceMenuState::default(),
            window: WindowMenuState {
                main_window_focused: true,
                ..Default::default()
            },
        }
    }
}

/// Build the platform-appropriate GPUI native menu hierarchy.
/// Preserves Electron roles: About, Quit, Edit, View, Window, Help, Move Workspace/Tab.
/// Intentionally avoids native Option/dead-key accelerators so IME and dead keys reach the terminal.
#[must_use]
pub fn build_app_menus(config: &AppMenuConfig, platform: Platform) -> Vec<Menu> {
    let is_mac = platform.is_mac();
    let app_name = config.app_name.as_str();

    let mut quit_items = Vec::new();
    if config.offer_quit_completely {
        quit_items.push(MenuItem::action("Quit Completely…", QuitCompletely));
    }
    let quit_label = if is_mac {
        format!("Quit {app_name}")
    } else {
        "Exit".to_owned()
    };
    quit_items.push(MenuItem::action(quit_label, Quit));

    let make_check_updates = || {
        MenuItem::action("Check for Updates…", CheckForUpdates)
            .disabled(!config.check_for_updates_enabled)
    };

    let edit_menu = Menu::new("Edit").items([
        MenuItem::os_action("Undo", Undo, OsAction::Undo),
        MenuItem::os_action("Redo", Redo, OsAction::Redo),
        MenuItem::separator(),
        MenuItem::os_action("Cut", Cut, OsAction::Cut),
        MenuItem::os_action("Copy", Copy, OsAction::Copy),
        MenuItem::os_action("Paste", Paste, OsAction::Paste),
        MenuItem::os_action("Select All", SelectAll, OsAction::SelectAll),
    ]);

    let appearance_submenu = Menu::new("Appearance").items([
        MenuItem::action("Toggle Left Sidebar", ToggleLeftSidebar),
        MenuItem::action("Toggle Right Sidebar", ToggleRightSidebar),
        MenuItem::action("Show Status Bar", ToggleStatusBar)
            .checked(config.appearance.status_bar_visible),
        MenuItem::separator(),
        MenuItem::action("Show Tasks Button", ToggleTasksButton)
            .checked(config.appearance.show_tasks_button),
        MenuItem::action("Show Automations Button", ToggleAutomationsButton)
            .checked(config.appearance.show_automations_button),
        MenuItem::action("Show Orca Mobile Button", ToggleMobileButton)
            .checked(config.appearance.show_mobile_button),
        MenuItem::action("Show Titlebar App Name", ToggleTitlebarAppName)
            .checked(config.appearance.show_titlebar_app_name),
    ]);

    let view_menu = Menu::new("View").items([
        MenuItem::action("Reload", Reload),
        MenuItem::action("Force Reload", ForceReload),
        MenuItem::action("Toggle Developer Tools", ToggleDevTools),
        MenuItem::separator(),
        MenuItem::action("Reset Size", ResetSize),
        MenuItem::action("Zoom In", ZoomIn),
        MenuItem::action("Zoom Out", ZoomOut),
        MenuItem::separator(),
        MenuItem::action("Open Worktree Palette", OpenWorktreePalette),
        MenuItem::separator(),
        MenuItem::action("Toggle Full Screen", ToggleFullScreen),
        MenuItem::separator(),
        MenuItem::submenu(appearance_submenu),
    ]);

    let mut window_items = vec![
        MenuItem::action("Minimize", MinimizeWindow),
        MenuItem::action("Zoom", ZoomWindow),
        MenuItem::separator(),
        MenuItem::action("Move Workspace to New Window", MoveWorkspaceToNewWindow)
            .disabled(!config.window.can_move_workspace_to_new_window),
        MenuItem::action("Move Tab to New Window", MoveTabToNewWindow)
            .disabled(!config.window.can_move_tab_to_new_window),
        MenuItem::action("Move Back to Main Window", MoveBackToMainWindow)
            .disabled(!config.window.can_move_back_to_main_window),
        MenuItem::separator(),
        MenuItem::action("Main Window", FocusMainWindow).checked(config.window.main_window_focused),
    ];
    for sec in &config.window.secondary_windows {
        window_items
            .push(MenuItem::action(sec.label.clone(), FocusMainWindow).checked(sec.checked));
    }
    if is_mac {
        window_items.push(MenuItem::separator());
        window_items.push(MenuItem::action("Bring All to Front", BringAllToFront));
    }
    let window_menu = Menu::new("Window").items(window_items);

    let mut help_items = vec![
        MenuItem::action("Report Crash…", ReportCrash),
        MenuItem::separator(),
        MenuItem::action("Explore Orca", ExploreOrca),
        MenuItem::action("Getting Started with Orca", GettingStarted),
    ];
    if !is_mac {
        help_items.push(MenuItem::separator());
        help_items.push(MenuItem::action(format!("About {app_name}"), About));
        help_items.push(make_check_updates());
    }
    let help_menu = Menu::new("Help").items(help_items);

    let mut menus = Vec::with_capacity(5);
    if is_mac {
        let mut app_items = vec![
            MenuItem::action(format!("About {app_name}"), About),
            make_check_updates(),
            MenuItem::action("Settings…", OpenSettings),
            MenuItem::separator(),
            MenuItem::os_submenu("Services", SystemMenuType::Services),
            MenuItem::separator(),
            MenuItem::action(format!("Hide {app_name}"), Hide),
            MenuItem::action("Hide Others", HideOthers),
            MenuItem::action("Show All", ShowAll),
            MenuItem::separator(),
        ];
        app_items.extend(quit_items);
        menus.push(Menu::new(app_name.to_owned()).items(app_items));
    } else {
        let mut file_items = vec![
            MenuItem::action("Settings…", OpenSettings),
            MenuItem::separator(),
        ];
        file_items.extend(quit_items);
        menus.push(Menu::new("File").items(file_items));
    }
    menus.push(edit_menu);
    menus.push(view_menu);
    menus.push(window_menu);
    menus.push(help_menu);
    menus
}

/// Apply the menus to GPUI via `cx.set_menus`.
pub fn apply_app_menus(cx: &App, config: &AppMenuConfig, platform: Platform) {
    cx.set_menus(build_app_menus(config, platform));
}

/// Coalesces bursty focus/selection/window updates so `cx.set_menus` runs at most once per interval.
#[derive(Debug)]
pub struct MenuRebuildScheduler {
    min_interval: Duration,
    last_rebuild: Option<Instant>,
    dirty: bool,
    last_config: Option<AppMenuConfig>,
    rebuild_count: u64,
}

impl MenuRebuildScheduler {
    #[must_use]
    pub fn new(min_interval: Duration) -> Self {
        Self {
            min_interval,
            last_rebuild: None,
            dirty: false,
            last_config: None,
            rebuild_count: 0,
        }
    }

    #[must_use]
    pub fn rebuild_count(&self) -> u64 {
        self.rebuild_count
    }

    #[must_use]
    pub fn is_dirty(&self) -> bool {
        self.dirty
    }

    /// Record a menu state change. Returns `true` if a rebuild should execute immediately now.
    pub fn request_rebuild(&mut self, config: &AppMenuConfig, now: Instant) -> bool {
        if self.last_config.as_ref() == Some(config) && !self.dirty {
            return false;
        }
        self.dirty = true;
        if let Some(last) = self.last_rebuild
            && now.saturating_duration_since(last) < self.min_interval
        {
            return false;
        }
        self.dirty = false;
        self.last_rebuild = Some(now);
        self.last_config = Some(config.clone());
        self.rebuild_count += 1;
        true
    }

    /// Flush a pending dirty rebuild if the throttle window has elapsed.
    pub fn flush_if_due(&mut self, config: &AppMenuConfig, now: Instant) -> bool {
        if !self.dirty {
            return false;
        }
        if let Some(last) = self.last_rebuild
            && now.saturating_duration_since(last) < self.min_interval
        {
            return false;
        }
        self.dirty = false;
        self.last_rebuild = Some(now);
        self.last_config = Some(config.clone());
        self.rebuild_count += 1;
        true
    }

    /// Apply menus to GPUI only when unthrottled and changed.
    pub fn maybe_apply(&mut self, cx: &App, config: &AppMenuConfig, platform: Platform) -> bool {
        if self.request_rebuild(config, Instant::now()) {
            apply_app_menus(cx, config, platform);
            true
        } else {
            false
        }
    }
}

impl Default for MenuRebuildScheduler {
    fn default() -> Self {
        Self::new(DEFAULT_MENU_REBUILD_THROTTLE)
    }
}
