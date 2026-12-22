//! Benchmark for T74 slice 1:
//! - 500 workspaces + 20 active agent spinners
//! - Per-ID notification isolation check (1 tick notifies 1 row, 0 other rows, 0 sidebar rebuilds)
//! - Frame draw time (median & p99 over 60 frames with 20 spinner ticks per frame)
//! - Sidebar RSS delta (before vs after mounting 500-workspace sidebar)
//!
//! Run with:
//! `ORCA_BACKGROUND_LAUNCH=1 cargo run --release -p orca-workbench --example bench_workbench --features headless-render`

use std::sync::Arc;
use std::time::{Duration, Instant};

use gpui::{AppContext as _, HeadlessAppContext, px, size};
use orca_theme::ThemeScheme;
use orca_ui::headless::current_rss_bytes;
use orca_ui::{AppStore, OrcaAssets, WindowRegistry};
use orca_workbench::{FixtureDataSource, LeftSidebarView, SidebarModel};

fn rss_mib() -> f64 {
    current_rss_bytes().unwrap_or(0) as f64 / (1024.0 * 1024.0)
}

fn percentile(sorted: &[f64], p: f64) -> f64 {
    if sorted.is_empty() {
        return 0.0;
    }
    let idx = ((sorted.len() as f64 * p).ceil() as usize)
        .saturating_sub(1)
        .min(sorted.len() - 1);
    sorted[idx]
}

fn cpu_time_secs() -> f64 {
    #[cfg(unix)]
    {
        let out = std::process::Command::new("ps")
            .args(["-o", "time=", "-p", &std::process::id().to_string()])
            .output();
        if let Ok(o) = out
            && let Ok(s) = std::str::from_utf8(&o.stdout)
        {
            let trimmed = s.trim();
            let parts: Vec<&str> = trimmed.split(':').collect();
            if parts.len() == 2
                && let (Ok(m), Ok(sec)) = (parts[0].parse::<f64>(), parts[1].parse::<f64>())
            {
                return m * 60.0 + sec;
            }
            if parts.len() == 3
                && let (Ok(h), Ok(m), Ok(sec)) = (
                    parts[0].parse::<f64>(),
                    parts[1].parse::<f64>(),
                    parts[2].parse::<f64>(),
                )
            {
                return h * 3600.0 + m * 60.0 + sec;
            }
        }
        0.0
    }
    #[cfg(not(unix))]
    {
        0.0
    }
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let text_system = gpui_platform::current_platform(true).text_system();
    let mut cx = HeadlessAppContext::with_platform(
        text_system,
        Arc::new(OrcaAssets),
        gpui_platform::current_headless_renderer,
    );
    cx.update(|cx| {
        AppStore::init(cx, ThemeScheme::Dark);
        WindowRegistry::init(cx, None);
    });

    // Warm up GPUI + Metal + font atlas with an empty 0-workspace sidebar first.
    let empty_source = FixtureDataSource::benchmark(0, 0);
    let empty_model = cx.update(|cx| cx.new(|cx| SidebarModel::from_source(&empty_source, cx)));
    let empty_window = cx.open_window(size(px(260.0), px(800.0)), move |_, cx| {
        cx.new(|cx| LeftSidebarView::new(empty_model, None, cx))
    })?;
    cx.update_window(empty_window.into(), |_, window, cx| {
        window.draw(cx).clear(cx);
    })?;
    cx.run_until_parked();
    let rss_before_500 = rss_mib();

    let source = FixtureDataSource::benchmark(500, 20);
    let window = cx.open_window(size(px(1280.0), px(800.0)), move |_, cx| {
        cx.new(|cx| {
            let shell = orca_workbench::WorkbenchShell::new(
                &source,
                orca_workbench::TabGroupLayout::demo(),
                Default::default(),
                cx,
            );
            shell.right.update(cx, |r, _| {
                *r =
                    orca_workbench::right_sidebar::RightSidebarView::demo(Default::default(), false)
            });
            shell
        })
    })?;
    let model = cx.read_window(&window, |v, cx| v.read(cx).sidebar_model.clone())?;
    // Warm-up draw.
    cx.update_window(window.into(), |_, window, cx| {
        window.draw(cx).clear(cx);
    })?;
    cx.run_until_parked();
    let rss_after_500 = rss_mib();
    let sidebar_rss_delta = (rss_after_500 - rss_before_500).max(0.0);

    // 1. Verify single-workspace tick isolation.
    let (sidebar_stats, active_stats, idle_stats) = cx.read_window(&window, |view, cx| {
        let v = view.read(cx).sidebar.read(cx);
        let s = v.stats();
        let a = v.row_view("ws-0000").map(|rv| rv.read(cx).stats());
        let i = v.row_view("ws-0025").map(|rv| rv.read(cx).stats());
        (s, a, i)
    })?;
    sidebar_stats.reset();
    let active_stats = active_stats.expect("ws-0000 exists");
    let idle_stats = idle_stats.expect("ws-0025 exists");
    active_stats.reset();
    idle_stats.reset();

    cx.update(|cx| {
        let entity = model
            .read(cx)
            .row_entity("ws-0000")
            .expect("ws-0000 entity");
        let ticked = entity.update(cx, |state, cx| {
            if !state.record.agent_status.is_working() {
                return false;
            }
            state.record.agent_status.advance_spinner();
            state.tick_count = state.tick_count.saturating_add(1);
            cx.notify();
            true
        });
        assert!(ticked, "ws-0000 should be working");
    });
    cx.update_window(window.into(), |_, window, cx| {
        window.draw(cx).clear(cx);
    })?;
    let single_tick_sidebar_notifies = sidebar_stats.notify_count();
    let single_tick_active_notifies = active_stats.notify_count();
    let single_tick_idle_notifies = idle_stats.notify_count();

    // 2. Measure 60 frames with 20 active agent spinners ticking every frame.
    let mut frame_ms = Vec::with_capacity(60);
    let mut tick_ms = Vec::with_capacity(60);
    let cpu_start = Instant::now();
    let active_entities = cx.update(|cx| {
        let m = model.read(cx);
        m.active_agent_ids
            .iter()
            .filter_map(|id| m.row_entity(id.as_ref()))
            .collect::<Vec<_>>()
    });
    for _ in 0..60 {
        let t0 = Instant::now();
        let ticked = cx.update(|cx| {
            let mut count = 0usize;
            for entity in &active_entities {
                count += usize::from(entity.update(cx, |state, cx| {
                    if !state.record.agent_status.is_working() {
                        return false;
                    }
                    state.record.agent_status.advance_spinner();
                    state.tick_count = state.tick_count.saturating_add(1);
                    cx.notify();
                    true
                }));
            }
            count
        });
        let t1 = Instant::now();
        assert_eq!(ticked, 20);
        cx.update_window(window.into(), |_, window, cx| {
            window.draw(cx).clear(cx);
        })?;
        let t2 = Instant::now();
        tick_ms.push((t1 - t0).as_secs_f64() * 1000.0);
        frame_ms.push((t2 - t0).as_secs_f64() * 1000.0);
    }
    let burst_elapsed = cpu_start.elapsed();

    frame_ms.sort_by(|a, b| a.total_cmp(b));
    tick_ms.sort_by(|a, b| a.total_cmp(b));

    // 3. Idle pass for 1000ms (zero ticks).
    sidebar_stats.reset();
    active_stats.reset();
    let idle_cpu_before = cpu_time_secs();
    let idle_start = Instant::now();
    std::thread::sleep(Duration::from_millis(1000));
    cx.run_until_parked();
    let idle_elapsed = idle_start.elapsed();
    let idle_cpu_after = cpu_time_secs();
    let idle_cpu_pct =
        ((idle_cpu_after - idle_cpu_before).max(0.0) / idle_elapsed.as_secs_f64()) * 100.0;
    let idle_notifies = sidebar_stats.notify_count() + active_stats.notify_count();

    let row_count = cx.read_window(&window, |view, cx| {
        view.read(cx).sidebar.read(cx).row_count(cx)
    })?;
    println!(
        "{{\
\"workspaces\":500,\
\"active_agents\":20,\
\"flattened_rows\":{row_count},\
\"single_tick_sidebar_notifies\":{single_tick_sidebar_notifies},\
\"single_tick_active_row_notifies\":{single_tick_active_notifies},\
\"single_tick_idle_row_notifies\":{single_tick_idle_notifies},\
\"tick_p50_ms\":{:.3},\
\"tick_p99_ms\":{:.3},\
\"frame_p50_ms\":{:.3},\
\"frame_p99_ms\":{:.3},\
\"burst_60_frames_ms\":{:.2},\
\"idle_elapsed_ms\":{:.2},\
\"idle_cpu_pct\":{:.2},\
\"idle_notifies\":{idle_notifies},\
\"rss_empty_sidebar_mib\":{rss_before_500:.2},\
\"rss_500ws_total_mib\":{rss_after_500:.2},\
\"sidebar_500ws_rss_delta_mib\":{sidebar_rss_delta:.2}\
}}",
        percentile(&tick_ms, 0.50),
        percentile(&tick_ms, 0.99),
        percentile(&frame_ms, 0.50),
        percentile(&frame_ms, 0.99),
        burst_elapsed.as_secs_f64() * 1000.0,
        idle_elapsed.as_secs_f64() * 1000.0,
        idle_cpu_pct,
    );

    Ok(())
}
