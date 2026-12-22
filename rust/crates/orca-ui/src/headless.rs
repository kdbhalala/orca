//! Offscreen headless rendering helper using GPUI's `HeadlessAppContext`.
//! Never opens, shows, focuses, or activates any window on the desktop.

use std::path::Path;
use std::sync::Arc;
use std::time::{Duration, Instant};

use gpui::{
    App, Entity, HeadlessAppContext, PlatformHeadlessRenderer, PlatformTextSystem, Render, Window,
    px, size,
};
use orca_theme::ThemeScheme;

use crate::icons::OrcaAssets;
use crate::store::AppStore;
use crate::window_manager::WindowRegistry;

/// Configuration for a single offscreen render pass.
pub struct OffscreenOptions<'a> {
    pub scheme: ThemeScheme,
    pub width: f32,
    pub height: f32,
    pub idle_duration: Duration,
    pub screenshot_path: Option<&'a Path>,
}

/// Metrics recorded while rendering an offscreen frame.
#[derive(Clone, Debug)]
pub struct HeadlessMetrics {
    pub time_to_first_frame: Duration,
    pub width: u32,
    pub height: u32,
    pub idle_rss_bytes: Option<u64>,
}

/// Renders a view offscreen using the supplied text system and headless GPU renderer factory.
pub fn render_view_offscreen<V: Render + 'static>(
    text_system: Arc<dyn PlatformTextSystem>,
    renderer_factory: impl Fn() -> gpui::Result<Option<Box<dyn PlatformHeadlessRenderer>>> + 'static,
    options: OffscreenOptions<'_>,
    init_state: impl FnOnce(&mut App),
    build_root: impl FnOnce(&mut Window, &mut App) -> Entity<V>,
) -> gpui::Result<HeadlessMetrics> {
    let start = Instant::now();
    let mut cx =
        HeadlessAppContext::with_platform(text_system, Arc::new(OrcaAssets), renderer_factory);
    cx.update(|cx| {
        AppStore::init(cx, options.scheme);
        WindowRegistry::init(cx, None);
        init_state(cx);
    });

    let window = cx.open_window(size(px(options.width), px(options.height)), build_root)?;
    cx.update_window(window.into(), |_, window, cx| {
        window.draw(cx).clear(cx);
    })?;
    cx.run_until_parked();
    let image = cx.capture_screenshot(window.into())?;
    let time_to_first_frame = start.elapsed();

    if !options.idle_duration.is_zero() {
        std::thread::sleep(options.idle_duration);
        cx.run_until_parked();
    }
    let idle_rss_bytes = current_rss_bytes();

    if let Some(path) = options.screenshot_path {
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        image.save(path)?;
    }

    Ok(HeadlessMetrics {
        time_to_first_frame,
        width: image.width(),
        height: image.height(),
        idle_rss_bytes,
    })
}

/// Query current process resident set size (RSS) in bytes on macOS and Linux.
#[must_use]
pub fn current_rss_bytes() -> Option<u64> {
    #[cfg(target_os = "macos")]
    {
        let out = std::process::Command::new("ps")
            .args(["-o", "rss=", "-p", &std::process::id().to_string()])
            .output()
            .ok()?;
        let kb: u64 = std::str::from_utf8(&out.stdout).ok()?.trim().parse().ok()?;
        Some(kb * 1024)
    }
    #[cfg(target_os = "linux")]
    {
        let status = std::fs::read_to_string("/proc/self/status").ok()?;
        let line = status.lines().find(|l| l.starts_with("VmRSS:"))?;
        let kb: u64 = line.split_whitespace().nth(1)?.parse().ok()?;
        Some(kb * 1024)
    }
    #[cfg(not(any(target_os = "macos", target_os = "linux")))]
    {
        None
    }
}
