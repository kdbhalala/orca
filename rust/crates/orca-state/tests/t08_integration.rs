use std::collections::BTreeMap;
use std::path::PathBuf;
use std::process::Command;
use std::time::Duration;

use orca_core::models::settings::SettingsSnapshot;
use orca_state::loading::{apply_settings_defaults, load_profile_state_at};
use orca_state::row_cache::{GITHUB_CACHE_SCHEMA_VERSION, GitHubCacheData, KeyedJsonRowCache};
use orca_state::store::ProfileStateStore;
use orca_state::topology::{
    CLOSED_TERMINAL_TAB_TOMBSTONE_TTL_MS, CloseSurfaceTarget, MAX_CLOSED_TERMINAL_TAB_TOMBSTONES,
    PaneLayoutNode, PersistedWorkspaceSession, SshRemotePtyLease, TerminalLayoutSnapshot,
    TerminalLeafMoveRefusal, TerminalLeafMoveRequest, TerminalLeafMoveResult, TerminalTabRecord,
    close_leaf_or_tab, move_terminal_leaf, normalize_terminal_layout, prune_closed_tab_tombstones,
    prune_retired_ssh_pty_leases, tabs_holding_leaf,
};
use serde_json::json;

fn repo_root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../../..")
        .canonicalize()
        .unwrap()
}

fn split_session() -> PersistedWorkspaceSession {
    let mut tabs_by_worktree = BTreeMap::new();
    tabs_by_worktree.insert(
        "wt-1".to_owned(),
        vec![TerminalTabRecord {
            id: "tab-src".to_owned(),
            pty_id: Some("pty-a".to_owned()),
            title: Some("Main".to_owned()),
            startup_cwd: Some("/tmp/wt-1".to_owned()),
            shell_override: None,
            extra: BTreeMap::new(),
        }],
    );
    let mut terminal_layouts_by_tab_id = BTreeMap::new();
    terminal_layouts_by_tab_id.insert(
        "tab-src".to_owned(),
        TerminalLayoutSnapshot {
            root: Some(PaneLayoutNode::Split {
                direction: "vertical".to_owned(),
                ratio: Some(0.5),
                first: Box::new(PaneLayoutNode::Leaf {
                    leaf_id: "leaf-a".to_owned(),
                }),
                second: Box::new(PaneLayoutNode::Leaf {
                    leaf_id: "leaf-b".to_owned(),
                }),
            }),
            active_leaf_id: Some("leaf-b".to_owned()),
            pty_ids_by_leaf_id: Some(BTreeMap::from([
                ("leaf-a".to_owned(), "pty-a".to_owned()),
                ("leaf-b".to_owned(), "pty-b".to_owned()),
            ])),
            titles_by_leaf_id: Some(BTreeMap::from([
                ("leaf-a".to_owned(), "Shell A".to_owned()),
                ("leaf-b".to_owned(), "Shell B".to_owned()),
            ])),
            ..Default::default()
        },
    );
    PersistedWorkspaceSession {
        active_repo_id: Some("repo-1".to_owned()),
        active_worktree_id: Some("wt-1".to_owned()),
        active_tab_id: Some("tab-src".to_owned()),
        tabs_by_worktree,
        terminal_layouts_by_tab_id,
        ..Default::default()
    }
}

#[test]
fn terminal_leaf_move_and_concurrent_close_invariants() {
    let mut session = split_session();
    let req = TerminalLeafMoveRequest {
        worktree_id: "wt-1".to_owned(),
        source_tab_id: "tab-src".to_owned(),
        target_tab_id: "tab-dst".to_owned(),
        leaf_id: "leaf-b".to_owned(),
        pty_id: Some("pty-b".to_owned()),
        keeps_source_pane: false,
    };

    // PTY mismatch refused without mutating state.
    let mut mismatch = req.clone();
    mismatch.pty_id = Some("wrong-pty".to_owned());
    assert_eq!(
        move_terminal_leaf(&mut session, &mismatch),
        TerminalLeafMoveResult::Refused(TerminalLeafMoveRefusal::PtyMismatch)
    );

    // Move succeeds atomically, transferring PTY binding & title.
    assert_eq!(
        move_terminal_leaf(&mut session, &req),
        TerminalLeafMoveResult::Moved {
            pty_id: Some("pty-b".to_owned())
        }
    );
    assert_eq!(tabs_holding_leaf(&session, "leaf-b"), vec!["tab-dst"]);
    assert_eq!(tabs_holding_leaf(&session, "leaf-a"), vec!["tab-src"]);
    assert_eq!(
        session.terminal_layouts_by_tab_id["tab-dst"]
            .titles_by_leaf_id
            .as_ref()
            .unwrap()["leaf-b"],
        "Shell B"
    );

    // Moving the last remaining pane with keeps_source_pane=true is refused.
    let last_req = TerminalLeafMoveRequest {
        worktree_id: "wt-1".to_owned(),
        source_tab_id: "tab-src".to_owned(),
        target_tab_id: "tab-third".to_owned(),
        leaf_id: "leaf-a".to_owned(),
        pty_id: Some("pty-a".to_owned()),
        keeps_source_pane: true,
    };
    assert_eq!(
        move_terminal_leaf(&mut session, &last_req),
        TerminalLeafMoveResult::Refused(TerminalLeafMoveRefusal::LastPane)
    );

    // Moving into an existing tab ID is refused.
    let mut dup_target = last_req.clone();
    dup_target.target_tab_id = "tab-dst".to_owned();
    assert_eq!(
        move_terminal_leaf(&mut session, &dup_target),
        TerminalLeafMoveResult::Refused(TerminalLeafMoveRefusal::TargetTabExists)
    );

    // Concurrent close: closing moved leaf at old tab is a no-op, then closing target tab
    // leaves no dead pane and records a tombstone.
    assert!(!close_leaf_or_tab(
        &mut session,
        "wt-1",
        CloseSurfaceTarget::Pane {
            tab_id: "tab-src".to_owned(),
            leaf_id: "leaf-b".to_owned(),
        },
        "user",
        10_000,
    ));
    assert!(close_leaf_or_tab(
        &mut session,
        "wt-1",
        CloseSurfaceTarget::Tab {
            tab_id: "tab-dst".to_owned(),
        },
        "cleanup",
        10_000,
    ));
    assert!(tabs_holding_leaf(&session, "leaf-b").is_empty());
    assert!(
        session
            .closed_terminal_tab_tombstones_by_tab_id
            .as_ref()
            .unwrap()
            .contains_key("tab-dst")
    );
}

#[test]
fn layout_normalization_tombstone_pruning_ssh_lease_retention_and_cohort_defaults() {
    // Duplicate leaf IDs repaired to unique IDs, stale expanded/title records removed.
    let mut layout = TerminalLayoutSnapshot {
        root: Some(PaneLayoutNode::Split {
            direction: "horizontal".to_owned(),
            ratio: Some(0.5),
            first: Box::new(PaneLayoutNode::Leaf {
                leaf_id: "dup".to_owned(),
            }),
            second: Box::new(PaneLayoutNode::Leaf {
                leaf_id: "dup".to_owned(),
            }),
        }),
        active_leaf_id: Some("missing".to_owned()),
        expanded_leaf_id: Some("missing".to_owned()),
        titles_by_leaf_id: Some(BTreeMap::from([
            ("dup".to_owned(), "Keep".to_owned()),
            ("ghost".to_owned(), "Drop".to_owned()),
        ])),
        ..Default::default()
    };
    assert!(normalize_terminal_layout(&mut layout));
    let mut leaves = Vec::new();
    layout.root.as_ref().unwrap().collect_leaves(&mut leaves);
    assert_eq!(leaves.len(), 2);
    assert_ne!(leaves[0], leaves[1]);
    assert!(layout.expanded_leaf_id.is_none());
    assert!(
        !layout
            .titles_by_leaf_id
            .as_ref()
            .unwrap()
            .contains_key("ghost")
    );

    // Tombstone TTL + 500 cap.
    let now = CLOSED_TERMINAL_TAB_TOMBSTONE_TTL_MS + 10_000;
    let mut tombs = BTreeMap::new();
    tombs.insert(
        "expired".to_owned(),
        orca_state::topology::ClosedTerminalTabTombstone {
            closed_at: 1,
            worktree_id: "wt-1".to_owned(),
            reason: Some("user".to_owned()),
        },
    );
    for i in 0..550 {
        tombs.insert(
            format!("t-{i}"),
            orca_state::topology::ClosedTerminalTabTombstone {
                closed_at: now - 1000 + i,
                worktree_id: "wt-1".to_owned(),
                reason: Some("user".to_owned()),
            },
        );
    }
    let pruned = prune_closed_tab_tombstones(&tombs, now);
    assert_eq!(pruned.len(), MAX_CLOSED_TERMINAL_TAB_TOMBSTONES);
    assert!(!pruned.contains_key("expired"));
    assert!(pruned.contains_key("t-549"));

    // SSH PTY lease retention keeps bound terminated lease, drops unreachable terminated lease.
    let session = split_session();
    let mut leases = vec![
        SshRemotePtyLease {
            pty_id: "pty-a".to_owned(),
            target_id: "ssh-1".to_owned(),
            tab_id: Some("tab-src".to_owned()),
            leaf_id: Some("leaf-a".to_owned()),
            state: "terminated".to_owned(),
            pending_kill: None,
            extra: BTreeMap::new(),
        },
        SshRemotePtyLease {
            pty_id: "pty-orphan".to_owned(),
            target_id: "ssh-1".to_owned(),
            tab_id: None,
            leaf_id: None,
            state: "terminated".to_owned(),
            pending_kill: None,
            extra: BTreeMap::new(),
        },
    ];
    let removed = prune_retired_ssh_pty_leases(&mut leases, "ssh-1", &[&session]);
    assert_eq!(removed, 1);
    assert_eq!(leases[0].pty_id, "pty-a");

    // Cohort defaults preserve existing saved values.
    let mut settings = SettingsSnapshot {
        default_tui_agent: Some("codex".to_owned()),
        ..Default::default()
    };
    settings
        .extra
        .insert("showMobileButton".to_owned(), json!(false));
    let defaults = BTreeMap::from([
        ("defaultTuiAgent".to_owned(), json!("claude")),
        ("showMobileButton".to_owned(), json!(true)),
        ("newCohortKey".to_owned(), json!("enabled")),
    ]);
    assert!(apply_settings_defaults(&mut settings, &defaults));
    assert_eq!(settings.default_tui_agent.as_deref(), Some("codex"));
    assert_eq!(settings.extra["showMobileButton"], json!(false));
    assert_eq!(settings.extra["newCohortKey"], json!("enabled"));
}

#[tokio::test]
async fn loads_ts_created_loading_store_and_github_cache_without_data_loss() {
    let dir = tempfile::tempdir().unwrap();
    let profile_dir = dir.path().join("profiles/t08-profile");
    let helper = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/ts_t08_helper.mts");
    let out = Command::new("pnpm")
        .current_dir(repo_root())
        .args([
            "exec",
            "tsx",
            helper.to_str().unwrap(),
            profile_dir.to_str().unwrap(),
            "t08-profile",
        ])
        .output()
        .expect("run ts_t08_helper.mts");
    assert!(
        out.status.success(),
        "helper failed: stdout={} stderr={}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );

    let store = ProfileStateStore::open_read_only(
        profile_dir.join("profile-state.db"),
        "t08-profile",
        true,
    )
    .await
    .unwrap();
    let loaded = load_profile_state_at(&store, 1_700_000_100_000)
        .await
        .unwrap();
    assert!(loaded.repaired_topology);
    assert_eq!(
        loaded
            .settings
            .as_ref()
            .unwrap()
            .default_tui_agent
            .as_deref(),
        Some("claude")
    );
    assert_eq!(loaded.ui["rightSidebarWidth"], json!(320));
    assert_eq!(loaded.catalog.repos.len(), 1);
    assert_eq!(loaded.catalog.worktree_meta.len(), 1);
    // Closed tab tombstone fenced `tab-closed` at load time.
    let wt_tabs = &loaded.workspace_session.tabs_by_worktree["wt-1"];
    assert_eq!(wt_tabs.len(), 1);
    assert_eq!(wt_tabs[0].id, "tab-live");
    assert_eq!(loaded.ssh_remote_pty_leases.len(), 2);

    // Lazy GitHub cache read matches TS-created orca-github-cache.db (schemaVersion 2).
    let (gh, rebuilt) = loaded.load_github_cache_lazy().unwrap();
    assert!(!rebuilt);
    assert_eq!(gh.pr["owner/repo#42"]["title"], json!("TS PR"));
    assert_eq!(gh.issue["owner/repo#7"]["title"], json!("TS Issue"));

    // TTL eviction drops expired entries while keeping fresh ones.
    let gh_store = loaded.github_cache_store().unwrap();
    let mut next_gh = GitHubCacheData::default();
    next_gh.pr.insert(
        "fresh".to_owned(),
        json!({ "title": "Fresh", "updatedAt": 1_700_000_100_000_i64 }),
    );
    next_gh.pr.insert(
        "old".to_owned(),
        json!({ "title": "Old", "updatedAt": 1_699_000_000_000_i64 }),
    );
    gh_store
        .save_with_ttl(&next_gh, Duration::from_secs(3600), 1_700_000_100_000)
        .unwrap();
    let (after_ttl, _) = gh_store.load().unwrap();
    assert!(after_ttl.pr.contains_key("fresh"));
    assert!(!after_ttl.pr.contains_key("old"));

    // Schema version mismatch rebuilds empty instead of failing.
    let wrong_ver = KeyedJsonRowCache::new(gh_store.path(), GITHUB_CACHE_SCHEMA_VERSION + 1, 25);
    let (rows, rebuilt) = wrong_ver.load_all_read_only().unwrap();
    assert!(rebuilt);
    assert!(rows.is_empty());

    store.close().await.unwrap();
}
