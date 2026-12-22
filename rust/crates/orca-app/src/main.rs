//! Orca GPUI desktop application binary (`orca-app`).

use std::path::PathBuf;
#[cfg(feature = "headless-render")]
use std::time::Duration;

use gpui::{App, AppContext as _};
use orca_pty::{PtyEnvOptions, ShellRequest};
use orca_terminal_view::{DEFAULT_SCROLLBACK, TerminalSession, TerminalView};
use orca_theme::ThemeScheme;
use orca_ui::{
    AppShell, AppStore, OrcaAssets, PrimitivesGallery, WindowRegistry, WindowRole,
    default_geometry_path, open_role_window, seed_demo_state,
};

#[cfg(feature = "mimalloc")]
#[global_allocator]
static GLOBAL: mimalloc::MiMalloc = mimalloc::MiMalloc;

#[derive(Debug)]
struct LaunchConfig {
    scheme: ThemeScheme,
    seeded: bool,
    primitives: bool,
    terminal_only: bool,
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
            seeded: false,
            primitives: false,
            terminal_only: false,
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

fn main() -> anyhow::Result<()> {
    let cfg = parse_args();

    #[cfg(feature = "headless-render")]
    if cfg.headless_screenshot.is_some() || cfg.print_metrics {
        return run_headless(cfg);
    }

    run_desktop(cfg)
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
                cx.new(|cx| AppShell::observed(cx).with_pane_view("pane-shell", term_view.into()))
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
    let app = if orca_ui::background_launch_enabled() {
        gpui_platform::headless()
    } else {
        gpui_platform::application()
    };

    app.with_assets(OrcaAssets).run(move |cx: &mut App| {
        AppStore::init(cx, cfg.scheme);
        WindowRegistry::init(cx, default_geometry_path());
        if cfg.seeded {
            seed_demo_state(cx);
        }
        if orca_ui::background_launch_enabled() {
            cx.quit();
            return;
        }
        let role = cfg.role.clone();
        let primitives = cfg.primitives;
        if primitives {
            let _ = open_role_window(cx, role, |_, cx| cx.new(|_| PrimitivesGallery::new()));
        } else {
            let _ = open_role_window(cx, role, |window, cx| {
                let session = spawn_local_shell_session();
                let term_view = cx.new(|cx| TerminalView::new(session, cx));
                let handle = gpui::Focusable::focus_handle(term_view.read(cx), cx);
                window.focus(&handle, cx);
                cx.new(|cx| AppShell::observed(cx).with_pane_view("pane-shell", term_view.into()))
            });
        }
    });
    Ok(())
}

fn spawn_local_shell_session() -> TerminalSession {
    let cwd = std::env::temp_dir();
    let req = ShellRequest {
        cwd: Some(cwd),
        ..Default::default()
    };
    let env_opts = PtyEnvOptions::default();
    match TerminalSession::spawn_shell(&req, &env_opts, 120, 36, DEFAULT_SCROLLBACK) {
        Ok(session) => session,
        Err(err) => {
            let fallback = TerminalSession::headless(120, 36, DEFAULT_SCROLLBACK);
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
