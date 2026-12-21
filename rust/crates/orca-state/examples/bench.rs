//! Benchmark for T07:
//! - Cold open + read of the full settings snapshot (target <= 5 ms)
//! - Process RSS delta of the crate's caches after open + loads (target <= 2 MiB)

use std::collections::BTreeMap;
use std::time::Instant;

use orca_core::models::settings::SettingsSnapshot;
use orca_state::store::ProfileStateStore;
use orca_state::types::{WorkspaceCatalogUpdate, WorkspaceSessionSnapshot};
use serde_json::json;

fn read_rss_bytes() -> u64 {
    #[cfg(target_os = "macos")]
    {
        #[repr(C)]
        struct Rusage {
            ru_utime: [i64; 2],
            ru_stime: [i64; 2],
            ru_maxrss: i64,
            _rest: [i64; 13],
        }
        // Use mach `task_basic_info` / `ps -o rss=` for current RSS rather than peak ru_maxrss.
        let pid = std::process::id();
        if let Ok(out) = std::process::Command::new("ps")
            .args(["-o", "rss=", "-p", &pid.to_string()])
            .output()
            && let Ok(s) = std::str::from_utf8(&out.stdout)
            && let Ok(kib) = s.trim().parse::<u64>()
        {
            return kib * 1024;
        }
        let _ = std::mem::size_of::<Rusage>();
        0
    }
    #[cfg(target_os = "linux")]
    {
        if let Ok(statm) = std::fs::read_to_string("/proc/self/statm")
            && let Some(pages_str) = statm.split_whitespace().nth(1)
            && let Ok(pages) = pages_str.parse::<u64>()
        {
            return pages * 4096;
        }
        0
    }
    #[cfg(not(any(target_os = "macos", target_os = "linux")))]
    {
        0
    }
}

#[tokio::main]
async fn main() {
    let dir = tempfile::tempdir().expect("tempdir");
    let db_path = dir.path().join("profile-state.db");
    let profile_id = "bench-profile";

    // Seed a realistic profile DB first, then close it so the timed run is truly cold.
    {
        let store = ProfileStateStore::open(&db_path, profile_id)
            .await
            .expect("seed open");
        let mut settings = SettingsSnapshot {
            default_tui_agent: Some("claude".into()),
            disabled_tui_agents: Some(vec!["aider".into()]),
            ..Default::default()
        };
        for i in 0..40 {
            settings.extra.insert(
                format!("settingKey{i}"),
                json!({ "enabled": i % 2 == 0, "value": i }),
            );
        }
        let r = store
            .write_settings(0, &settings)
            .await
            .expect("seed settings");

        let mut meta = BTreeMap::new();
        for i in 0..100 {
            meta.insert(
                format!("wt-{i}"),
                json!({ "displayName": format!("worktree-{i}"), "archived": false }),
            );
        }
        let r = store
            .write_workspace_catalog(
                r.revision,
                &WorkspaceCatalogUpdate {
                    worktree_meta: Some(meta),
                    ..Default::default()
                },
            )
            .await
            .expect("seed catalog");

        let mut tabs = BTreeMap::new();
        for i in 0..20 {
            tabs.insert(
                format!("wt-{i}"),
                json!([{ "id": format!("tab-{i}"), "title": "Shell" }]),
            );
        }
        store
            .write_workspace_session(
                r.revision,
                &WorkspaceSessionSnapshot {
                    active_worktree_id: Some("wt-0".into()),
                    tabs_by_worktree: Some(tabs),
                    ..Default::default()
                },
            )
            .await
            .expect("seed session");
        store.close().await.expect("seed close");
    }

    let rss_before = read_rss_bytes();
    let t0 = Instant::now();
    let store = ProfileStateStore::open(&db_path, profile_id)
        .await
        .expect("cold open");
    let (_, settings) = store.read_settings().await.expect("cold read settings");
    let cold_open_and_read = t0.elapsed();
    let rss_after_settings = read_rss_bytes();

    assert!(settings.is_some());

    let t1 = Instant::now();
    let catalog = store
        .read_workspace_catalog()
        .await
        .expect("read 100-workspace catalog");
    let catalog_read = t1.elapsed();
    let (_, session) = store.read_workspace_session().await.expect("read session");
    let rss_after_all = read_rss_bytes();

    assert_eq!(catalog.worktree_meta.len(), 100);
    assert!(session.is_some());

    // Measure cached settings read latency too.
    let t2 = Instant::now();
    let _ = store.cached_settings().await.expect("cached settings");
    let cached_read = t2.elapsed();

    let delta_kib = rss_after_all.saturating_sub(rss_before) / 1024;
    let settings_delta_kib = rss_after_settings.saturating_sub(rss_before) / 1024;

    println!(
        "cold open + read settings: {:.3} ms (target <= 5.000 ms)",
        cold_open_and_read.as_secs_f64() * 1000.0
    );
    println!(
        "read 100-workspace catalog: {:.3} ms (target <= 25.000 ms)",
        catalog_read.as_secs_f64() * 1000.0
    );
    println!(
        "cached settings read: {:.3} ms",
        cached_read.as_secs_f64() * 1000.0
    );
    println!(
        "RSS before: {} KiB | after settings: {} KiB (+{} KiB) | after catalog+session: {} KiB (+{} KiB, target <= 2048 KiB)",
        rss_before / 1024,
        rss_after_settings / 1024,
        settings_delta_kib,
        rss_after_all / 1024,
        delta_kib
    );

    store.close().await.expect("close");
}
