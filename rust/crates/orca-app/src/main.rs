//! Orca GPUI desktop application binary (`orca-app`).

use std::path::PathBuf;
#[cfg(feature = "headless-render")]
use std::time::Duration;

use gpui::{App, AppContext as _};
use orca_keymap::{
    AppMenuConfig, KeybindingFileSnapshot, KeybindingReadOptions, KeymapState,
    MacOptionAsAltSetting, Platform, apply_app_menus, gpui_keymap, read_keybinding_file,
    user_keybindings_path,
};
use orca_os::badge::Badge;
use orca_os::desktop::DesktopPermit;
use orca_os::instance::{self, Claim, Primary};
use orca_os::links::DeepLink;
use orca_os::notifications::Notifier;
use orca_os::tray::{Tray, TrayAction};
#[cfg(all(feature = "gate", target_os = "macos"))]
use orca_pty::{PtyEnvOptions, ShellRequest};
use orca_terminal_view::TerminalSession;
#[cfg(feature = "headless-render")]
use orca_terminal_view::{DEFAULT_SCROLLBACK, TerminalView};
#[cfg(feature = "headless-render")]
use orca_terminal_view::{SplitAxis, SplitTerminalView, TerminalPalette};
use orca_theme::ThemeScheme;
use orca_ui::{
    AppStore, OrcaAssets, PrimitivesGallery, WindowRegistry, WindowRole, default_geometry_path,
    open_role_window, seed_demo_state,
};
use tokio::sync::mpsc;

#[cfg(feature = "mimalloc")]
#[global_allocator]
static GLOBAL: mimalloc::MiMalloc = mimalloc::MiMalloc;

#[derive(Debug)]
struct LaunchConfig {
    scheme: ThemeScheme,
    /// `--scheme` wins over the stored theme.
    scheme_forced: bool,
    seeded: bool,
    primitives: bool,
    terminal_only: bool,
    split_demo: bool,
    floating_demo: bool,
    role: WindowRole,
    headless_screenshot: Option<PathBuf>,
    width: f32,
    height: f32,
    idle_ms: u64,
    print_metrics: bool,
    search_query: Option<String>,
    search_regex: bool,
    hover_link: Option<(usize, usize)>,
}

impl Default for LaunchConfig {
    fn default() -> Self {
        Self {
            scheme: ThemeScheme::Dark,
            scheme_forced: false,
            seeded: false,
            primitives: false,
            terminal_only: false,
            split_demo: false,
            floating_demo: false,
            role: WindowRole::Main,
            headless_screenshot: None,
            width: 1280.0,
            height: 800.0,
            idle_ms: 0,
            print_metrics: false,
            search_query: None,
            search_regex: false,
            hover_link: None,
        }
    }
}

fn parse_args() -> LaunchConfig {
    let mut cfg = LaunchConfig::default();
    let mut args = std::env::args().skip(1);
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--scheme" => {
                cfg.scheme_forced = true;
                if let Some(val) = args.next() {
                    cfg.scheme = if val.eq_ignore_ascii_case("light") {
                        ThemeScheme::Light
                    } else {
                        ThemeScheme::Dark
                    };
                }
            }
            "--role" => {
                if let Some(val) = args.next() {
                    cfg.role = match val.as_str() {
                        "dashboard" => WindowRole::DashboardPopout,
                        "space" => WindowRole::Space {
                            space_id: "default".to_owned(),
                        },
                        "floating-terminal" => WindowRole::FloatingTerminal {
                            pane_id: "pane-shell".to_owned(),
                        },
                        _ => WindowRole::Main,
                    };
                }
            }
            "--seeded" => cfg.seeded = true,
            "--primitives" => cfg.primitives = true,
            "--terminal-only" => cfg.terminal_only = true,
            "--split-demo" => cfg.split_demo = true,
            "--floating-demo" => cfg.floating_demo = true,
            "--headless-screenshot" => {
                cfg.headless_screenshot = args.next().map(PathBuf::from);
            }
            "--width" => {
                if let Some(w) = args.next().and_then(|v| v.parse::<f32>().ok()) {
                    cfg.width = w.clamp(320.0, 4096.0);
                }
            }
            "--height" => {
                if let Some(h) = args.next().and_then(|v| v.parse::<f32>().ok()) {
                    cfg.height = h.clamp(220.0, 4096.0);
                }
            }
            "--idle-ms" => {
                if let Some(ms) = args.next().and_then(|v| v.parse::<u64>().ok()) {
                    cfg.idle_ms = ms;
                }
            }
            "--print-metrics" => cfg.print_metrics = true,
            "--search" => cfg.search_query = args.next(),
            "--search-regex" => cfg.search_regex = true,
            // What follows is a link from the OS, never a flag.
            "--" => break,
            "--hover-link" => {
                if let Some(val) = args.next()
                    && let Some((r, c)) = val.split_once(':')
                    && let (Ok(row), Ok(col)) = (r.parse::<usize>(), c.parse::<usize>())
                {
                    cfg.hover_link = Some((row, col));
                }
            }
            _ => {}
        }
    }
    cfg
}

#[cfg(all(feature = "gate", target_os = "macos"))]
mod gate;

fn main() -> anyhow::Result<()> {
    #[cfg(all(feature = "gate", target_os = "macos"))]
    if let Ok(mode) = std::env::var("GATE_MODE") {
        anyhow::ensure!(
            orca_ui::background_launch_enabled(),
            "Set ORCA_BACKGROUND_LAUNCH=1"
        );
        gate::mark("main");
        if mode == "seed" {
            return gate::seed();
        }
    }
    let cfg = parse_args();

    #[cfg(feature = "headless-render")]
    if cfg.headless_screenshot.is_some() || cfg.print_metrics {
        return run_headless(cfg);
    }

    run_desktop(cfg).inspect_err(|error| orca_os::startup::show_fatal(&error.to_string()))
}

/// `ORCA_APP_INSTANCE_DIR` isolates a profile. Otherwise background launches claim nothing, so
/// they never reach the user's running app.
fn claim_instance(
    forwarded: mpsc::Sender<Vec<String>>,
    args: &[String],
) -> anyhow::Result<Option<Option<Primary>>> {
    let dir = std::env::var_os("ORCA_APP_INSTANCE_DIR")
        .map(PathBuf::from)
        .or_else(|| DesktopPermit::acquire().and_then(|_| instance::default_dir()));
    let Some(dir) = dir else {
        return Ok(Some(None));
    };
    match instance::claim(&dir, args, forwarded) {
        Ok(Claim::Primary(primary)) => Ok(Some(Some(primary))),
        Ok(Claim::Forwarded) => Ok(None),
        Ok(Claim::Unreachable) => anyhow::bail!("Orca is already running and did not answer"),
        // As Electron: a lock that cannot be set up does not block startup.
        Err(error) => {
            eprintln!("Single-instance lock unavailable: {error}");
            Ok(Some(None))
        }
    }
}

/// Raise the window for a later launch or a link. No link has a screen yet, so none acts.
fn route_launches(
    window: gpui::WindowHandle<orca_workbench::WorkbenchShell>,
    mut launches: mpsc::Receiver<Vec<String>>,
    cx: &mut App,
) {
    let permit = DesktopPermit::acquire();
    cx.spawn(async move |cx| {
        while let Some(args) = launches.recv().await {
            for link in args.iter().filter_map(|arg| DeepLink::parse(arg)) {
                eprintln!("Received an orca link: {}", link.kind());
            }
            if permit.is_some() {
                let _ = window.update(cx, |_, window, cx| {
                    cx.activate(true);
                    window.activate_window();
                });
            }
        }
    })
    .detach();
}

#[cfg(feature = "headless-render")]
fn run_headless(cfg: LaunchConfig) -> anyhow::Result<()> {
    let text_system = gpui_platform::current_platform(true).text_system();
    let options = orca_ui::headless::OffscreenOptions {
        scheme: cfg.scheme,
        width: cfg.width,
        height: cfg.height,
        idle_duration: Duration::from_millis(cfg.idle_ms),
        screenshot_path: cfg.headless_screenshot.as_deref(),
    };
    let seeded = cfg.seeded;
    let search_query = cfg.search_query.clone();
    let search_regex = cfg.search_regex;
    let hover_link = cfg.hover_link;
    let split_demo = cfg.split_demo;
    let floating_demo = cfg.floating_demo;
    let metrics = if cfg.primitives {
        orca_ui::headless::render_view_offscreen(
            text_system,
            gpui_platform::current_headless_renderer,
            options,
            move |cx: &mut App| {
                if seeded {
                    seed_demo_state(cx);
                }
            },
            |_, cx| cx.new(|_| PrimitivesGallery::new()),
        )?
    } else if split_demo || floating_demo {
        orca_ui::headless::render_view_offscreen(
            text_system,
            gpui_platform::current_headless_renderer,
            options,
            move |cx: &mut App| {
                if seeded {
                    seed_demo_state(cx);
                }
            },
            move |window, cx| {
                let primary = cx.new(|cx| {
                    let mut v = TerminalView::new(seeded_terminal_session(), cx);
                    if let Some(q) = search_query {
                        v.open_search(cx);
                        if search_regex {
                            v.set_search_regex(true, cx);
                        }
                        v.set_search_query(q, cx);
                    }
                    if let Some((row, col)) = hover_link {
                        v.set_hovered_link_at_cell(row, col, cx);
                    }
                    v
                });
                let right_top = cx.new(|cx| TerminalView::new(seeded_inline_image_session(), cx));
                let light_palette = TerminalPalette::from_theme(&orca_ui::OrcaTheme::light());
                let right_bottom = cx.new(|cx| {
                    TerminalView::new(seeded_light_session(), cx).with_palette(light_palette)
                });
                let split = cx.new(|cx| SplitTerminalView::new(primary, cx));
                let _p2 = split.update(cx, |s, cx| {
                    s.set_pane_title(1, "build — zsh");
                    s.split_with_view(
                        SplitAxis::Horizontal,
                        Some(1),
                        right_top,
                        "images — kitty/iterm2/sixel",
                        window,
                        cx,
                    )
                });
                let _p3 = split.update(cx, |s, cx| {
                    s.split_with_view(
                        SplitAxis::Vertical,
                        Some(2),
                        right_bottom,
                        "notes — light surface",
                        window,
                        cx,
                    )
                });
                if floating_demo {
                    let float_view = cx.new(|cx| {
                        let s = TerminalSession::headless(54, 16, DEFAULT_SCROLLBACK);
                        s.feed_bytes(
                            b"\x1b]2;floating \xe2\x80\x94 scratch shell\x07\
                              \x1b[1;36mfloating@orca\x1b[0m \x1b[2m(overlay)\x1b[0m\r\n\
                              $ git status -sb\r\n\
                              ## kdbhalala/rust-t15c-terminal\r\n\
                               M orca-terminal-view/src/element.rs\r\n\
                               A orca-terminal-view/src/split.rs\r\n\
                               A orca-terminal-view/src/floating.rs\r\n\
                               A orca-terminal-view/src/images/\r\n\
                              \r\n\
                              \x1b[1;32m$\x1b[0m ",
                        );
                        TerminalView::new(s, cx)
                    });
                    split.update(cx, |s, cx| {
                        s.set_floating_view(float_view, true, cx);
                    });
                }
                split
            },
        )?
    } else if cfg.terminal_only {
        orca_ui::headless::render_view_offscreen(
            text_system,
            gpui_platform::current_headless_renderer,
            options,
            move |cx: &mut App| {
                if seeded {
                    seed_demo_state(cx);
                }
            },
            move |window, cx| {
                let view = cx.new(|cx| {
                    let mut v = TerminalView::new(seeded_terminal_session(), cx);
                    if let Some(q) = search_query {
                        v.open_search(cx);
                        if search_regex {
                            v.set_search_regex(true, cx);
                        }
                        v.set_search_query(q, cx);
                    }
                    if let Some((row, col)) = hover_link {
                        v.set_hovered_link_at_cell(row, col, cx);
                    }
                    v
                });
                let handle = gpui::Focusable::focus_handle(view.read(cx), cx);
                window.focus(&handle, cx);
                view
            },
        )?
    } else {
        orca_ui::headless::render_view_offscreen(
            text_system,
            gpui_platform::current_headless_renderer,
            options,
            move |cx: &mut App| {
                if seeded {
                    seed_demo_state(cx);
                }
            },
            move |window, cx| {
                let term_view = cx.new(|cx| {
                    let mut v = TerminalView::new(seeded_terminal_session(), cx);
                    if let Some(q) = search_query {
                        v.open_search(cx);
                        if search_regex {
                            v.set_search_regex(true, cx);
                        }
                        v.set_search_query(q, cx);
                    }
                    if let Some((row, col)) = hover_link {
                        v.set_hovered_link_at_cell(row, col, cx);
                    }
                    v
                });
                let handle = gpui::Focusable::focus_handle(term_view.read(cx), cx);
                window.focus(&handle, cx);
                workbench(term_view, cx)
            },
        )?
    };

    if cfg.print_metrics {
        let rss_mib = metrics
            .idle_rss_bytes
            .map(|b| b as f64 / (1024.0 * 1024.0))
            .unwrap_or(0.0);
        println!(
            "{{\"time_to_first_frame_ms\":{:.2},\"idle_rss_bytes\":{},\"idle_rss_mib\":{:.2},\"width\":{},\"height\":{}}}",
            metrics.time_to_first_frame.as_secs_f64() * 1000.0,
            metrics.idle_rss_bytes.unwrap_or(0),
            rss_mib,
            metrics.width,
            metrics.height,
        );
    }

    Ok(())
}

fn run_desktop(cfg: LaunchConfig) -> anyhow::Result<()> {
    orca_os::startup::check_os(true).map_err(anyhow::Error::msg)?;
    let (forwarded, launches) = mpsc::channel(16);
    let args: Vec<String> = std::env::args().skip(1).collect();
    let Some(primary) = claim_instance(forwarded.clone(), &args)? else {
        return Ok(());
    };
    // Windows and Linux deliver a cold-start link as an argument.
    let _ = forwarded.try_send(args);
    let background = orca_ui::background_launch_enabled();
    if (!background || std::env::var_os("ORCA_WORKBENCH_DATA_DIR").is_some()) && !cfg.primitives {
        let root = orca_workbench::catalog::catalog_root().map_err(anyhow::Error::msg)?;
        orca_os::startup::writable(&root).map_err(anyhow::Error::msg)?;
        TerminalSession::configure_daemon(root);
    }
    let startup = (!cfg.primitives && (!background || cfg!(target_os = "macos")))
        .then(|| std::thread::spawn(orca_workbench::Startup::prepare));
    let app = if background && cfg!(target_os = "macos") {
        // Accessory policy has to precede launch: no Dock icon, menu bar or activation.
        gpui_platform::application().with_windowing(gpui::WindowingRequest::Headless)
    } else if background {
        gpui_platform::headless()
    } else {
        gpui_platform::application()
    };

    // macOS delivers links as events; unrouted schemes stay ignored.
    app.on_open_urls(move |urls| {
        let links: Vec<String> = urls
            .into_iter()
            .filter(|url| DeepLink::parse(url).is_some())
            .collect();
        if !links.is_empty() {
            let _ = forwarded.try_send(links);
        }
    });

    app.with_assets(OrcaAssets).run(move |cx: &mut App| {
        if let Some(permit) = DesktopPermit::acquire() {
            orca_os::protocol::register(permit);
        }
        AppStore::init(cx, cfg.scheme);
        WindowRegistry::init(cx, default_geometry_path());
        let platform = Platform::current();
        let snapshot = load_startup_keybindings(platform);
        KeymapState::init(cx, snapshot, MacOptionAsAltSetting::Auto);
        register_app_actions(cx);
        apply_app_menus(cx, &AppMenuConfig::default(), platform);
        if cfg.seeded {
            seed_demo_state(cx);
        }
        // Only AppKit keeps an unshown window alive.
        if background && !cfg!(target_os = "macos") {
            cx.quit();
            return;
        }
        let role = cfg.role.clone();
        let primitives = cfg.primitives;
        if primitives {
            let _ = open_role_window(cx, role, |_, cx| cx.new(|_| PrimitivesGallery::new()));
        } else {
            #[cfg(all(feature = "gate", target_os = "macos"))]
            let mut terminal = None;
            let _window = open_role_window(cx, role, |window, cx| {
                let startup = startup
                    .and_then(|job| job.join().ok())
                    .unwrap_or_else(orca_workbench::Startup::prepare);
                let forced = cfg.scheme_forced.then_some(cfg.scheme);
                let shell = workbench_for_window(window, cx, startup, forced);
                #[cfg(all(feature = "gate", target_os = "macos"))]
                {
                    // A restored chat in front leaves no active terminal; the gate needs one.
                    let active = shell.read(cx).tab_groups.read(cx).active_terminal_view(cx);
                    terminal = Some(active.unwrap_or_else(|| {
                        cx.new(|cx| TerminalView::new(TerminalSession::headless(80, 24, 100), cx))
                    }));
                }
                shell
            });
            if let Ok(window) = &_window {
                let quit_win = *window;
                cx.on_app_quit(move |cx| {
                    let _ = quit_win.update(cx, |shell, _, cx| {
                        shell.flush_settings();
                        shell.shutdown_all_terminals(cx);
                    });
                    async {}
                })
                .detach();
                let _ = window.update(cx, |shell, window, cx| {
                    shell.bind_window_activation(window, cx);
                });
                route_notification_clicks(*window, cx);
                route_launches(*window, launches, cx);
                show_desktop_status(*window, cx);
                if let Some(primary) = primary {
                    // Held until exit.
                    cx.on_app_quit(move |_| {
                        let _held = &primary;
                        async {}
                    })
                    .detach();
                }
            }
            #[cfg(all(feature = "gate", target_os = "macos"))]
            if let (Ok(window), Some(terminal)) = (_window, terminal) {
                gate::start(window, terminal, cx);
            }
        }
    });
    Ok(())
}

/// Background launches get no permit, so they never create a notification center.
fn route_notification_clicks(
    window: gpui::WindowHandle<orca_workbench::WorkbenchShell>,
    cx: &mut App,
) {
    let Some((notifier, mut clicks)) = DesktopPermit::acquire().and_then(Notifier::new) else {
        return;
    };
    let notifier = std::rc::Rc::new(notifier);
    let _ = window.update(cx, |shell, _, _| {
        shell.set_notifier(Some(std::rc::Rc::clone(&notifier)));
    });
    cx.spawn(async move |cx| {
        // Lives as long as the listener: it owns the click delegate.
        let _notifier = notifier;
        while let Some(target) = clicks.recv().await {
            let _ = window.update(cx, |shell, window, cx| {
                window.activate_window();
                if !shell.reveal(&target.workspace_id, target.tab_id, window, cx) {
                    eprintln!("The notification's workspace no longer exists");
                }
            });
        }
    })
    .detach();
}

/// Tray and dock badge, following the sidebar. Background launches create neither.
fn show_desktop_status(window: gpui::WindowHandle<orca_workbench::WorkbenchShell>, cx: &mut App) {
    let Some(permit) = DesktopPermit::acquire() else {
        return;
    };
    let Ok((model, hwnd)) = window.update(cx, |shell, window, _| {
        (shell.sidebar_model.clone(), win32_window(window))
    }) else {
        return;
    };
    let (actions, mut clicked) = mpsc::unbounded_channel();
    let mut tray = Tray::new(permit, actions);
    let mut badge = Badge::new(permit);
    let mut update = move |model: gpui::Entity<orca_workbench::SidebarModel>, cx: &mut App| {
        let model = model.read(cx);
        let unread = model
            .row_states
            .values()
            .filter(|row| row.read(cx).record.unread_count > 0)
            .count();
        badge.set(u32::try_from(unread).unwrap_or(u32::MAX), hwnd);
        if let Some(tray) = &mut tray {
            tray.set_active_agents(model.running_agent_count());
        }
    };
    update(model.clone(), cx);
    cx.observe(&model, update).detach();
    cx.spawn(async move |cx| {
        while let Some(action) = clicked.recv().await {
            match action {
                TrayAction::Open => {
                    let _ = window.update(cx, |_, window, cx| {
                        cx.activate(true);
                        window.activate_window();
                    });
                }
                TrayAction::Quit => cx.update(|cx| cx.quit()),
            }
        }
    })
    .detach();
}

fn win32_window(window: &gpui::Window) -> Option<isize> {
    use raw_window_handle::{HasWindowHandle, RawWindowHandle};
    match HasWindowHandle::window_handle(window).ok()?.as_raw() {
        RawWindowHandle::Win32(handle) => Some(handle.hwnd.get()),
        _ => None,
    }
}

fn load_startup_keybindings(platform: Platform) -> KeybindingFileSnapshot {
    if let Ok(custom) = std::env::var("ORCA_KEYBINDINGS_PATH") {
        let path = PathBuf::from(custom);
        return read_keybinding_file(&path, platform, &KeybindingReadOptions::default());
    }
    if orca_ui::background_launch_enabled() {
        return KeybindingFileSnapshot::empty(platform);
    }
    if let Some(home) = std::env::var_os("HOME").or_else(|| std::env::var_os("USERPROFILE")) {
        let path = user_keybindings_path(&PathBuf::from(home));
        return read_keybinding_file(&path, platform, &KeybindingReadOptions::default());
    }
    KeybindingFileSnapshot::empty(platform)
}

fn register_app_actions(cx: &mut App) {
    cx.on_action(|_: &gpui_keymap::Quit, cx| cx.quit());
    cx.on_action(|_: &gpui_keymap::QuitCompletely, cx| cx.quit());
    cx.on_action(|_: &gpui_keymap::ToggleLeftSidebar, cx| {
        if let Some(store) = cx.try_global::<AppStore>() {
            let entity = store.sidebar_open.clone();
            entity.update(cx, |open, cx| {
                *open = !*open;
                cx.notify();
            });
        }
    });
    cx.on_action(|_: &gpui_keymap::ToggleRightSidebar, cx| {
        if let Some(store) = cx.try_global::<AppStore>() {
            let entity = store.right_sidebar_open.clone();
            entity.update(cx, |open, cx| {
                *open = !*open;
                cx.notify();
            });
        }
    });
}

#[cfg(all(feature = "gate", target_os = "macos"))]
fn spawn_local_shell_session() -> TerminalSession {
    spawn_shell(DEFAULT_SCROLLBACK)
}

#[cfg(all(feature = "gate", target_os = "macos"))]
fn spawn_shell(scrollback: usize) -> TerminalSession {
    let cwd = std::env::var_os(if cfg!(windows) { "USERPROFILE" } else { "HOME" })
        .map(PathBuf::from)
        .filter(|p| p.is_dir() && p.parent().is_some())
        .unwrap_or_else(std::env::temp_dir);
    let req = ShellRequest {
        cwd: Some(cwd),
        ..Default::default()
    };
    let env_opts = PtyEnvOptions {
        inherited: std::env::vars_os()
            .filter_map(|(k, v)| Some((k.into_string().ok()?, v.into_string().ok()?)))
            .collect(),
        ..Default::default()
    };
    match TerminalSession::spawn_shell(&req, &env_opts, 120, 36, scrollback) {
        Ok(session) => session,
        Err(err) => {
            let fallback = TerminalSession::headless(120, 36, scrollback);
            fallback.feed_bytes(format!("Failed to start local shell: {err}\r\n").as_bytes());
            fallback
        }
    }
}

#[cfg(feature = "headless-render")]
fn seeded_terminal_session() -> TerminalSession {
    let session = TerminalSession::headless(48, 36, DEFAULT_SCROLLBACK);
    let fixture = concat!(
        "\x1b[1;32mdemo@orca\x1b[0m \x1b[1;34m~/src/orca\x1b[0m\r\n",
        "\x1b[2m(kdbhalala/rust-t15-terminal)\x1b[0m\r\n",
        "$ cargo check -p orca-terminal-view\r\n",
        "  \x1b[1;32mChecking\x1b[0m alacritty_terminal v0.26.0\r\n",
        "  \x1b[1;32mChecking\x1b[0m orca-pty v0.1.0\r\n",
        "  \x1b[1;32mChecking\x1b[0m orca-terminal-view v0.1.0\r\n",
        "  \x1b[1;32mFinished\x1b[0m `dev` profile in 1.42s\r\n",
        "\r\n",
        "\x1b[1mBold\x1b[0m \x1b[3mItalic\x1b[0m \x1b[4mUnderline\x1b[0m ",
        "\x1b[9mStrike\x1b[0m \x1b[2mDim\x1b[0m \x1b[7m Inv \x1b[0m\r\n",
        "\x1b[1mANSI:\x1b[0m ",
        "\x1b[41m  \x1b[42m  \x1b[43m  \x1b[44m  \x1b[45m  \x1b[46m  \x1b[47m  \x1b[0m ",
        "\x1b[48;2;255;120;60m  \x1b[48;2;120;200;255m  \x1b[48;2;160;120;255m  \x1b[0m\r\n",
        "\x1b[1mWide:\x1b[0m 日本語 中文 한국어 🚀 ⚡ ✓\r\n",
        "\x1b[1;33mNote:\x1b[0m \x1b[4;36mBatched glyph runs (GPUI)\x1b[0m\r\n",
        "\x1b[1mDocs:\x1b[0m \x1b]8;id=docs;https://orca.example/terminal\x07Orca Terminal Guide\x1b]8;;\x07\r\n",
        "\x1b[1mLink:\x1b[0m https://example.com/demo/search-and-links\r\n",
        "\r\n",
        "\x1b[1;32m$\x1b[0m echo \"GPU terminal ready\"",
    );
    session.feed_bytes(fixture.as_bytes());
    session
}

#[cfg(feature = "headless-render")]
fn seeded_inline_image_session() -> TerminalSession {
    let session = TerminalSession::headless(52, 18, DEFAULT_SCROLLBACK);
    // Synthetic 48x32 RGBA gradient image for Kitty graphics demo (raw f=32).
    let (w, h) = (48usize, 32usize);
    let mut rgba = Vec::with_capacity(w * h * 4);
    for y in 0..h {
        for x in 0..w {
            let r = ((x * 255) / (w - 1)) as u8;
            let g = ((y * 255) / (h - 1)) as u8;
            let b = 200u8;
            rgba.extend_from_slice(&[r, g, b, 255]);
        }
    }
    let b64 = encode_b64_simple(&rgba);
    session.feed_bytes(b"\x1b[1mInline Images (Kitty + Sixel):\x1b[0m\r\n\r\n");
    session.feed_bytes(format!("\x1b_Ga=T,f=32,s={w},v={h},c=14,r=5;{b64}\x1b\\").as_bytes());
    session.feed_bytes(
        b"\r\n\r\n\r\n\r\n\r\n\r\n\x1b[2mKitty RGBA32 gradient (14x5 cells)\x1b[0m\r\n\r\n",
    );
    // Sixel 3-band color bar (60x18 px).
    session.feed_bytes(
        b"\x1bP0;1q\"1;1;60;18\
          #1;2;90;30;35!60~-\
          #2;2;30;78;48!60~-\
          #3;2;30;55;95!60~\x1b\\",
    );
    session.feed_bytes(b"\r\n\r\n\x1b[2mSixel 3-band palette bar (60x18 px)\x1b[0m");
    session
}

#[cfg(feature = "headless-render")]
fn seeded_light_session() -> TerminalSession {
    let session = TerminalSession::headless(52, 16, DEFAULT_SCROLLBACK);
    session.feed_bytes(
        b"\x1b[1;34mdemo@orca\x1b[0m \x1b[2m(light terminal inside dark app)\x1b[0m\r\n\
          Header polarity follows terminal bg luminance.\r\n\
          \x1b[1;32m$\x1b[0m echo \"split ok\"",
    );
    session
}

#[cfg(feature = "headless-render")]
fn encode_b64_simple(input: &[u8]) -> String {
    const TABLE: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(input.len().div_ceil(3) * 4);
    for chunk in input.chunks(3) {
        let b0 = chunk[0];
        let b1 = *chunk.get(1).unwrap_or(&0);
        let b2 = *chunk.get(2).unwrap_or(&0);
        let n = (u32::from(b0) << 16) | (u32::from(b1) << 8) | u32::from(b2);
        out.push(TABLE[((n >> 18) & 63) as usize] as char);
        out.push(TABLE[((n >> 12) & 63) as usize] as char);
        out.push(if chunk.len() > 1 {
            TABLE[((n >> 6) & 63) as usize] as char
        } else {
            '='
        });
        out.push(if chunk.len() > 2 {
            TABLE[(n & 63) as usize] as char
        } else {
            '='
        });
    }
    out
}

/// The only place the real home is read for agent hooks.
fn hook_home() -> Option<orca_agents::install::HookHome> {
    let var = if cfg!(windows) { "USERPROFILE" } else { "HOME" };
    let home = std::path::PathBuf::from(std::env::var_os(var)?);
    let claude = std::env::var_os("CLAUDE_CONFIG_DIR").map(Into::into);
    home.is_absolute()
        .then(|| orca_agents::install::HookHome::new(home, claude))
}

fn workbench_for_window(
    window: &mut gpui::Window,
    cx: &mut App,
    mut startup: orca_workbench::Startup,
    forced_scheme: Option<ThemeScheme>,
) -> gpui::Entity<orca_workbench::WorkbenchShell> {
    use orca_workbench::*;
    let shell = cx.new(|cx| {
        WorkbenchShell::new(
            &startup.source,
            TabGroupLayout::single(vec![WorkbenchTab {
                id: 1,
                workspace_id: "local".into(),
                title: "Terminal".into(),
                kind: WorkbenchTabKind::Terminal,
                dirty: false,
                pinned: false,
                has_activity: false,
            }]),
            AppRailConfig::default(),
            cx,
        )
    });
    let tabs = shell.read(cx).tab_groups.clone();
    if let Some(root) = TerminalSession::daemon_root() {
        let stored = std::mem::take(&mut startup.settings);
        shell.update(cx, |s, cx| {
            if let Some(home) = hook_home() {
                s.set_hook_installer(orca_agents::install::HookInstaller::start(home));
            }
            s.start_settings(root.to_path_buf(), stored, forced_scheme, window, cx);
        });
        tabs.update(cx, |t, cx| {
            t.take_startup(&mut startup);
            t.enable_restart(root, cx)
        });
    }
    let has_ws = shell
        .read(cx)
        .sidebar_model
        .read(cx)
        .active_workspace_record(cx)
        .is_some();
    if has_ws {
        shell.update(cx, |s, cx| s.bind_initial_workspace(window, cx));
    } else {
        tabs.update(cx, |t, cx| t.bind_default_terminal(window, cx));
    }
    shell
}

#[cfg(feature = "headless-render")]
fn workbench(
    term_view: gpui::Entity<TerminalView>,
    cx: &mut App,
) -> gpui::Entity<orca_workbench::WorkbenchShell> {
    use orca_workbench::*;
    let source = catalog::load().unwrap_or_else(|e| {
        eprintln!("Workspace catalog unavailable: {e}");
        OrcaStateDataSource::from_catalog(&Default::default())
    });
    cx.new(|cx| {
        let shell = WorkbenchShell::new(
            &source,
            TabGroupLayout::single(vec![WorkbenchTab {
                id: 1,
                workspace_id: "local".into(),
                title: "Terminal".into(),
                kind: WorkbenchTabKind::Terminal,
                dirty: false,
                pinned: false,
                has_activity: false,
            }]),
            AppRailConfig::default(),
            cx,
        );
        shell
            .tab_groups
            .update(cx, |tabs, _| tabs.attach_tab_view(1, term_view.into()));
        shell
    })
}
