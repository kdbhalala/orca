//! Benchmark for T08:
//! Startup load of a profile with 50 workspaces and 200 terminals in topology
//! (target <= 20 ms) and RSS delta (target <= 4 MiB).

use std::collections::BTreeMap;
use std::time::Instant;

use orca_core::models::settings::SettingsSnapshot;
use orca_state::loading::{load_profile_state, persist_topology_state};
use orca_state::store::ProfileStateStore;
use orca_state::topology::{
    PaneLayoutNode, PersistedWorkspaceSession, TerminalLayoutSnapshot, TerminalTabRecord,
};
use orca_state::types::WorkspaceCatalogUpdate;
use serde_json::json;

fn read_rss_bytes() -> u64 {
    #[cfg(target_os = "macos")]
    {
        let pid = std::process::id();
        if let Ok(out) = std::process::Command::new("ps")
            .args(["-o", "rss=", "-p", &pid.to_string()])
            .output()
            && let Ok(s) = std::str::from_utf8(&out.stdout)
            && let Ok(kib) = s.trim().parse::<u64>()
        {
            return kib * 1024;
        }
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
    let profile_id = "bench-t08";

    // Seed 50 workspaces and 200 terminal tabs/layouts, then close so timed load is cold.
    {
        let store = ProfileStateStore::open(&db_path, profile_id)
            .await
            .expect("seed open");
        let settings = SettingsSnapshot {
            default_tui_agent: Some("claude".into()),
            disabled_tui_agents: Some(vec!["aider".into()]),
            ..Default::default()
        };
        let r = store.write_settings(0, &settings).await.expect("settings");

        let mut worktree_meta = BTreeMap::new();
        let mut tabs_by_worktree = BTreeMap::new();
        let mut terminal_layouts_by_tab_id = BTreeMap::new();

        for w in 0..50 {
            let wt_id = format!("wt-{w}");
            worktree_meta.insert(
                wt_id.clone(),
                json!({ "displayName": format!("workspace-{w}"), "isArchived": false }),
            );
            let mut tabs = Vec::with_capacity(4);
            for t in 0..4 {
                let tab_id = format!("tab-{w}-{t}");
                let leaf_a = format!("leaf-{w}-{t}-a");
                let leaf_b = format!("leaf-{w}-{t}-b");
                let pty_id = format!("pty-{w}-{t}");
                tabs.push(TerminalTabRecord {
                    id: tab_id.clone(),
                    pty_id: Some(pty_id.clone()),
                    title: Some(format!("Shell {t}")),
                    startup_cwd: Some(format!("/work/ws-{w}")),
                    shell_override: None,
                    extra: BTreeMap::new(),
                });
                terminal_layouts_by_tab_id.insert(
                    tab_id,
                    TerminalLayoutSnapshot {
                        root: Some(PaneLayoutNode::Split {
                            direction: "vertical".into(),
                            ratio: Some(0.5),
                            first: Box::new(PaneLayoutNode::Leaf {
                                leaf_id: leaf_a.clone(),
                            }),
                            second: Box::new(PaneLayoutNode::Leaf {
                                leaf_id: leaf_b.clone(),
                            }),
                        }),
                        active_leaf_id: Some(leaf_a.clone()),
                        pty_ids_by_leaf_id: Some(BTreeMap::from([(leaf_a, pty_id)])),
                        ..Default::default()
                    },
                );
            }
            tabs_by_worktree.insert(wt_id, tabs);
        }

        let r = store
            .write_workspace_catalog(
                r.revision,
                &WorkspaceCatalogUpdate {
                    worktree_meta: Some(worktree_meta),
                    ..Default::default()
                },
            )
            .await
            .expect("catalog");
        let session = PersistedWorkspaceSession {
            active_worktree_id: Some("wt-0".into()),
            active_tab_id: Some("tab-0-0".into()),
            tabs_by_worktree,
            terminal_layouts_by_tab_id,
            ..Default::default()
        };
        persist_topology_state(&store, r.revision, Some(&session), None, None)
            .await
            .expect("topology");
        store.close().await.expect("seed close");
    }

    let rss_before = read_rss_bytes();
    let t0 = Instant::now();
    let store = ProfileStateStore::open(&db_path, profile_id)
        .await
        .expect("cold open");
    let loaded = load_profile_state(&store).await.expect("startup load");
    let elapsed = t0.elapsed();
    let rss_after = read_rss_bytes();

    assert_eq!(loaded.catalog.worktree_meta.len(), 50);
    assert_eq!(loaded.total_terminal_tabs(), 200);

    println!(
        "T08 startup load (50 workspaces, 200 terminals): {:.3} ms (target <= 20.000 ms)",
        elapsed.as_secs_f64() * 1000.0
    );
    println!(
        "RSS before: {} KiB | after: {} KiB | delta: {} KiB (target <= 4096 KiB)",
        rss_before / 1024,
        rss_after / 1024,
        rss_after.saturating_sub(rss_before) / 1024
    );

    drop(loaded);
    store.close().await.expect("close");
}
