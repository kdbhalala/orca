use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::process::Command;

use orca_core::models::settings::SettingsSnapshot;
use orca_state::atomic::{
    AtomicSnapshotWriter, AtomicSnapshotWriterOptions, durable_write_temp_path,
    ensure_profile_state_authority_marker, remove_stale_temp_files,
};
use orca_state::paths::{
    AppPathMode, is_valid_profile_id, profile_state_db_file, resolve_app_data_path_from,
    resolve_headless_user_data_from,
};
use orca_state::store::ProfileStateStore;
use orca_state::types::{
    DomainMutation, OrcaProfileIndex, OrcaProfileSummary, load_profile_index,
    normalize_profile_index, save_profile_index,
};
use orca_state::{Error, access};
use rusqlite::Connection;
use serde_json::{Value, json};

fn repo_root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../../..")
        .canonicalize()
        .unwrap()
}

fn ts_helper_script() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/ts_db_helper.mts")
}

fn run_ts_helper(mode: &str, db_path: &Path, profile_id: &str) -> std::process::Output {
    Command::new("pnpm")
        .current_dir(repo_root())
        .args([
            "exec",
            "tsx",
            ts_helper_script().to_str().unwrap(),
            mode,
            db_path.to_str().unwrap(),
            profile_id,
        ])
        .output()
        .expect("run pnpm exec tsx helper")
}

#[tokio::test]
async fn opens_ts_created_db_reads_known_rows_and_round_trips_back_to_ts() {
    let dir = tempfile::tempdir().unwrap();
    let profile_id = "test-profile-1";
    let db_path = profile_state_db_file(dir.path(), profile_id);

    let created = run_ts_helper("create", &db_path, profile_id);
    assert!(
        created.status.success(),
        "TS helper failed: stdout={} stderr={}",
        String::from_utf8_lossy(&created.stdout),
        String::from_utf8_lossy(&created.stderr)
    );

    // 1. Open read-only and verify all known rows (including split parts & normalized automationRuns).
    let ro = ProfileStateStore::open_read_only(&db_path, profile_id, true)
        .await
        .unwrap();
    assert!(ro.is_read_only());

    let (rev, settings) = ro.read_settings().await.unwrap();
    let settings = settings.expect("settings row present");
    assert_eq!(settings.default_tui_agent.as_deref(), Some("claude"));
    assert_eq!(
        settings.disabled_tui_agents.as_deref(),
        Some(&["aider".to_owned()][..])
    );
    assert_eq!(
        settings.extra.get("theme").and_then(Value::as_str),
        Some("dark")
    );
    let hooks = ro.read_agent_hook_settings().await.unwrap();
    assert!(!hooks.agent_status_hooks_enabled);
    assert_eq!(hooks.disabled_tui_agents, vec!["aider"]);

    let catalog = ro.read_workspace_catalog().await.unwrap();
    assert_eq!(catalog.repos.len(), 1);
    assert_eq!(catalog.repos[0].id, "repo-1");
    assert_eq!(catalog.repos[0].display_name.as_deref(), Some("orca-test"));
    assert_eq!(catalog.projects.len(), 1);
    assert_eq!(catalog.projects[0].id, "proj-1");
    assert_eq!(catalog.project_groups.len(), 1);
    assert_eq!(catalog.project_groups[0].name, "Default");
    assert_eq!(catalog.folder_workspaces.len(), 1);
    assert_eq!(catalog.folder_workspaces[0].id, "fw-1");
    assert!(catalog.folder_workspaces[0].is_pinned);
    assert_eq!(catalog.worktree_meta.len(), 2);
    assert_eq!(
        catalog.worktree_meta["wt-1"]["displayName"].as_str(),
        Some("main-wt")
    );

    let (_, session) = ro.read_workspace_session().await.unwrap();
    let session = session.expect("workspaceSession present");
    assert_eq!(session.active_repo_id.as_deref(), Some("repo-1"));
    assert_eq!(session.active_worktree_id.as_deref(), Some("wt-1"));
    assert_eq!(session.tabs_by_worktree.as_ref().unwrap().len(), 2);

    let (_, runs_raw) = ro
        .read_domain_json("automationRuns")
        .await
        .unwrap()
        .unwrap();
    let runs: Value = serde_json::from_str(&runs_raw).unwrap();
    assert_eq!(runs.as_array().unwrap().len(), 2);
    assert_eq!(runs[0]["id"].as_str(), Some("run-1"));
    assert_eq!(runs[1]["status"].as_str(), Some("running"));

    ro.close().await.unwrap();

    // 2. Open writable, mutate settings + split domain + automationRuns, ensure NO schema_meta table.
    let rw = ProfileStateStore::open(&db_path, profile_id).await.unwrap();
    assert!(!rw.is_read_only());

    let res = rw
        .update_settings(|s| {
            s.default_tui_agent = Some("codex".to_owned());
            s.extra.insert("theme".to_owned(), json!("light"));
        })
        .await
        .unwrap();
    assert!(res.changed);
    assert_eq!(res.revision, rev + 1);

    let conflict = rw
        .write_settings(rev, &SettingsSnapshot::default())
        .await
        .unwrap_err();
    assert!(matches!(conflict, Error::RevisionConflict { .. }));

    let mut next_session = session.clone();
    next_session.active_worktree_id = Some("wt-2".to_owned());
    let res2 = rw
        .write_workspace_session(res.revision, &next_session)
        .await
        .unwrap();
    assert!(res2.changed);

    let res3 = rw
        .write_domains(
            res2.revision,
            vec![DomainMutation::set_json(
                "automationRuns",
                json!([
                    { "id": "run-1", "status": "succeeded", "startedAt": 1700000000000_i64 },
                    { "id": "run-3", "status": "queued", "startedAt": 1700000020000_i64 }
                ])
                .to_string(),
            )],
        )
        .await
        .unwrap();
    assert!(res3.changed);
    rw.close().await.unwrap();

    // Ensure profile-state.db never gained a schema_meta write-floor table or bumped user_version.
    let conn = Connection::open(&db_path).unwrap();
    let user_ver: i64 = conn
        .query_row("PRAGMA user_version", [], |r| r.get(0))
        .unwrap();
    assert_eq!(user_ver, 3);
    let schema_meta_count: i64 = conn
        .query_row(
            "SELECT COUNT(*) FROM sqlite_master WHERE type = 'table' AND name = 'schema_meta'",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(schema_meta_count, 0);
    drop(conn);

    // 3. Re-read the Rust-modified DB using real TypeScript code!
    let verified = run_ts_helper("read", &db_path, profile_id);
    assert!(
        verified.status.success(),
        "TS read-back failed: stdout={} stderr={}",
        String::from_utf8_lossy(&verified.stdout),
        String::from_utf8_lossy(&verified.stderr)
    );
    let parsed: Value = serde_json::from_slice(&verified.stdout).unwrap();
    assert_eq!(parsed["revision"].as_i64(), Some(res3.revision));
    assert_eq!(
        parsed["state"]["settings"]["defaultTuiAgent"].as_str(),
        Some("codex")
    );
    assert_eq!(parsed["state"]["settings"]["theme"].as_str(), Some("light"));
    assert_eq!(
        parsed["state"]["workspaceSession"]["activeWorktreeId"].as_str(),
        Some("wt-2")
    );
    assert_eq!(
        parsed["state"]["automationRuns"][1]["id"].as_str(),
        Some("run-3")
    );
}

#[tokio::test]
async fn fresh_rust_db_matches_spec_schema_and_handles_newer_version_and_authority_marker() {
    let dir = tempfile::tempdir().unwrap();
    let db_path = dir.path().join("profile-state.db");

    // Authority marker without DB must fail closed.
    ensure_profile_state_authority_marker(&db_path).unwrap();
    let err = ProfileStateStore::open(&db_path, "local-default")
        .await
        .err()
        .expect("missing DB with authority marker must error");
    assert!(matches!(err, Error::AuthorityMissing(_)));

    // Remove marker to test fresh creation.
    std::fs::remove_file(dir.path().join("profile-state.db.authority")).unwrap();
    let store = ProfileStateStore::open(&db_path, "local-default")
        .await
        .unwrap();
    store.ensure_authority_marker().unwrap();
    let settings = SettingsSnapshot {
        default_tui_agent: Some("claude".to_owned()),
        ..Default::default()
    };
    let wr = store.write_settings(0, &settings).await.unwrap();
    assert!(wr.changed);
    assert_eq!(wr.revision, 1);

    // Backup creation + pruning to 5.
    let bk = store.create_backup().await.unwrap();
    assert!(bk.path.exists());
    assert_eq!(store.list_backups().unwrap().len(), 1);
    store.close().await.unwrap();

    // Bump user_version to 4 and confirm open_with_config opens read-only without mutating header.
    {
        let conn = Connection::open(&db_path).unwrap();
        conn.execute_batch("PRAGMA user_version = 4").unwrap();
    }
    let newer = ProfileStateStore::open(&db_path, "local-default")
        .await
        .unwrap();
    assert!(newer.is_read_only());
    let (_, read_settings) = newer.read_settings().await.unwrap();
    assert_eq!(
        read_settings.unwrap().default_tui_agent.as_deref(),
        Some("claude")
    );
    let err = newer
        .write_settings(1, &SettingsSnapshot::default())
        .await
        .unwrap_err();
    assert!(matches!(err, Error::ReadOnly));
    newer.close().await.unwrap();
    let conn = Connection::open(&db_path).unwrap();
    let ver: i64 = conn
        .query_row("PRAGMA user_version", [], |r| r.get(0))
        .unwrap();
    assert_eq!(ver, 4);
}

#[test]
fn atomic_writer_crash_mid_write_leaves_old_file_intact() {
    // Child-process mode invoked by the parent test below to simulate a hard crash mid-write.
    if let Ok(target) = std::env::var("ORCA_STATE_CRASH_TARGET") {
        let target_path = PathBuf::from(target);
        let tmp = durable_write_temp_path(&target_path, None);
        use std::io::Write;
        let mut f = std::fs::File::create(&tmp).unwrap();
        f.write_all(b"{\"partial\": true, \"truncated\":").unwrap();
        f.flush().unwrap();
        // Hard-terminate before fsync or rename (no destructors / cleanup run).
        std::process::abort();
    }

    let dir = tempfile::tempdir().unwrap();
    let target = dir.path().join("orca-profile-index.json");
    let original = json!({
        "schemaVersion": 1,
        "activeProfileId": "local-default",
        "profiles": [OrcaProfileSummary::default_local(1700000000000)]
    })
    .to_string();

    let writer = AtomicSnapshotWriter::new(
        &target,
        AtomicSnapshotWriterOptions {
            file_mode: Some(0o600),
            directory_mode: Some(0o700),
            skip_unchanged: true,
        },
    );
    writer.write_sync(|| original.clone()).unwrap();

    // Spawn a child that crashes mid-write of the temp file.
    let exe = std::env::current_exe().unwrap();
    let status = Command::new(exe)
        .args([
            "--exact",
            "atomic_writer_crash_mid_write_leaves_old_file_intact",
            "--nocapture",
        ])
        .env("ORCA_STATE_CRASH_TARGET", &target)
        .status()
        .unwrap();
    assert!(!status.success(), "child should have aborted");

    // Old file must remain byte-for-byte intact and valid JSON.
    let after_crash = std::fs::read_to_string(&target).unwrap();
    assert_eq!(after_crash, original);
    let _parsed: Value = serde_json::from_str(&after_crash).unwrap();

    // Leftover temp file should exist and be cleanable once minimum age passes.
    let tmps: Vec<_> = std::fs::read_dir(dir.path())
        .unwrap()
        .flatten()
        .filter(|e| e.file_name().to_string_lossy().ends_with(".tmp"))
        .collect();
    assert!(!tmps.is_empty(), "expected abandoned temp file from crash");
    let removed = remove_stale_temp_files(&target, Some(std::time::Duration::ZERO), None);
    assert_eq!(removed, tmps.len());

    // Subsequent writes succeed cleanly.
    let updated = json!({ "ok": true }).to_string();
    writer.write_sync(|| updated.clone()).unwrap();
    assert_eq!(std::fs::read_to_string(&target).unwrap(), updated);
}

#[test]
fn path_resolution_profile_index_and_access_lock_protocol() {
    // Profile ID validation blocks traversal.
    assert!(is_valid_profile_id("local-default"));
    assert!(is_valid_profile_id("Work_2026-01"));
    assert!(!is_valid_profile_id(""));
    assert!(!is_valid_profile_id("../escape"));
    assert!(!is_valid_profile_id("-leading-dash"));
    assert!(!is_valid_profile_id("a/b"));

    // Per-OS path resolution.
    let mac =
        resolve_app_data_path_from(true, false, Some(Path::new("/Users/u")), None, None, None)
            .unwrap();
    assert_eq!(mac, PathBuf::from("/Users/u/Library/Application Support"));

    let win = resolve_app_data_path_from(
        false,
        true,
        None,
        None,
        Some(Path::new(r"C:\Users\u\AppData\Roaming")),
        None,
    )
    .unwrap();
    assert_eq!(win, PathBuf::from(r"C:\Users\u\AppData\Roaming"));

    let linux = resolve_app_data_path_from(
        false,
        false,
        Some(Path::new("/home/u")),
        Some(Path::new("/custom/cfg")),
        None,
        None,
    )
    .unwrap();
    assert_eq!(linux, PathBuf::from("/custom/cfg"));

    let headless = resolve_headless_user_data_from(
        None,
        Some(Path::new("/xdg/data")),
        Some(Path::new("/home/u")),
    )
    .unwrap();
    assert_eq!(headless, PathBuf::from("/xdg/data/Orca"));
    let _ = AppPathMode::HeadlessOrcad;

    // Profile index save/load round-trip + normalization.
    let dir = tempfile::tempdir().unwrap();
    let idx = OrcaProfileIndex {
        schema_version: 1,
        active_profile_id: "local-default".into(),
        profiles: vec![OrcaProfileSummary::default_local(100)],
    };
    save_profile_index(dir.path(), &idx).unwrap();
    let loaded = load_profile_index(dir.path()).unwrap().unwrap();
    assert_eq!(loaded, idx);

    let normalized = normalize_profile_index(&json!({
        "schemaVersion": 1,
        "activeProfileId": "../bad",
        "profiles": [
            { "id": "../bad", "name": "Bad", "kind": "local", "createdAt": 1, "updatedAt": 1, "lastOpenedAt": 1, "avatar": { "kind": "initials", "initials": "B", "color": "neutral" } },
            { "id": "good-1", "name": "Good", "kind": "local", "createdAt": 1, "updatedAt": 1, "lastOpenedAt": 1, "avatar": { "kind": "initials", "initials": "G", "color": "neutral" } }
        ]
    }))
    .unwrap();
    assert_eq!(normalized.profiles.len(), 1);
    assert_eq!(normalized.active_profile_id, "good-1");

    // Cross-process access lock protocol.
    assert!(!access::is_maintenance_locked(dir.path()));
    let mut part = access::acquire_runtime_admission(dir.path()).unwrap();
    part.assert_active().unwrap();
    assert!(access::acquire_maintenance(dir.path()).is_err());
    part.release().unwrap();

    let mut maint = access::acquire_maintenance(dir.path()).unwrap();
    maint.assert_profile("local-default").unwrap();
    assert!(access::is_maintenance_locked(dir.path()));
    assert!(access::acquire_runtime_admission(dir.path()).is_err());
    maint.release().unwrap();
    assert!(!access::is_maintenance_locked(dir.path()));

    let _unused: BTreeMap<String, Value> = BTreeMap::new();
}
