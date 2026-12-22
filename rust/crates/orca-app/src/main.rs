//! Orca GPUI desktop application binary (`orca-app`).

use std::path::PathBuf;
#[cfg(feature = "headless-render")]
use std::time::Duration;

use gpui::{App, AppContext as _};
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
    role: WindowRole,
    headless_screenshot: Option<PathBuf>,
    width: f32,
    height: f32,
    idle_ms: u64,
    print_metrics: bool,
}

impl Default for LaunchConfig {
    fn default() -> Self {
        Self {
            scheme: ThemeScheme::Dark,
            seeded: false,
            primitives: false,
            role: WindowRole::Main,
            headless_screenshot: None,
            width: 1280.0,
            height: 800.0,
            idle_ms: 0,
            print_metrics: false,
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
            |_, cx| cx.new(AppShell::observed),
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
            let _ = open_role_window(cx, role, |_, cx| cx.new(AppShell::observed));
        }
    });
    Ok(())
}
