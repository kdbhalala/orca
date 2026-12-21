//! cargo run --release -p orca-state --example bench_t29
use orca_state::workspace::{RawWorkspace, WorkspaceRegistry, set_meta_flag};
use serde_json::json;
use std::time::Instant;

fn main() {
    let reg = WorkspaceRegistry::new();
    for i in 0..500 {
        reg.upsert(
            &format!("repo::/w/{i}"),
            RawWorkspace::Worktree {
                meta: json!({"displayName": format!("w{i}"), "isUnread": false}),
                connection_id: None,
            },
        );
    }
    let mut rx = reg.subscribe();
    let start = Instant::now();
    let mut seen = 0;
    for tick in 0..100 {
        for i in 0..500 {
            reg.update(&format!("repo::/w/{i}"), |r| {
                set_meta_flag(r, "isUnread", tick % 2 == 0)
            });
            while rx.try_recv().is_ok() {
                seen += 1;
            }
        }
    }
    let elapsed = start.elapsed();
    println!("{seen} deltas over 500 workspaces x 100 updates in {elapsed:?}");
    println!("one tick (500 updates) = {:?}", elapsed / 100);
}
