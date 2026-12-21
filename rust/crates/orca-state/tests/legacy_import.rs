use orca_state::{
    ProfileStateStore,
    import::{ImportOutcome, import_legacy_profile},
    paths::*,
};
use serde_json::{Value, json};
use std::fs;

#[tokio::test]
async fn preserves_every_domain_and_never_reimports_over_newer_edits() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    let id = DEFAULT_LOCAL_ORCA_PROFILE_ID;
    let source = legacy_data_file_path(root);
    let original = json!({
        "settings":{"theme":"dark","unknown":{"enabled":false,"nested":[null,0,"雪"]}},
        "repos":[{"id":"r","path":"W:\\git","future":"keep"}],
        "workspaceSessionsByHostId":{"remote":{"tabsByWorktree":{"w":[{"id":"tab","ptyId":"pty"}]}}},
        "folderWorkspaces":[{"id":"f","path":"/data"}],
        "automationRuns":[{"id":"run","future":{"tags":["keep"]}}],
        "futureDomain":{"empty":[],"explicit":null,"counter":9007199254740993u64}
    });
    let bytes = serde_json::to_vec_pretty(&original).unwrap();
    fs::write(&source, &bytes).unwrap();
    let store = ProfileStateStore::open_profile(root, id).await.unwrap();
    let snapshot = store.read_snapshot_raw().await.unwrap();
    assert_eq!(snapshot.revision, 1);
    assert_eq!(
        serde_json::from_str::<Value>(&snapshot.to_json()).unwrap(),
        original
    );
    store
        .import_json(r#"{"newer":true}"#.into(), Some(1))
        .await
        .unwrap();
    store.close().await.unwrap();
    assert_eq!(
        import_legacy_profile(root, id).await.unwrap(),
        ImportOutcome::Existing
    );
    let store = ProfileStateStore::open_profile(root, id).await.unwrap();
    assert_eq!(
        store.read_snapshot_raw().await.unwrap().to_json(),
        r#"{"newer":true}"#
    );
    assert_eq!(fs::read(source).unwrap(), bytes);
}

#[tokio::test]
async fn truncated_import_never_publishes_partial_state_and_can_retry_from_backup() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    let id = "other";
    fs::create_dir_all(profile_dir(root, id)).unwrap();
    let source = profile_data_file(root, id);
    let db = profile_state_db_file(root, id);
    let broken = r#"{"settings":{"x":1},"ui":"#;
    fs::write(&source, broken).unwrap();
    fs::write(legacy_data_file_path(root), "{}").unwrap();
    assert!(ProfileStateStore::open_profile(root, id).await.is_err());
    assert!(!has_profile_state_database_files(&db));
    assert!(!has_profile_state_authority_marker(&db).unwrap());
    let backup = profile_backup_path(&source, 4);
    fs::write(&backup, r#"{"backup":true}"#).unwrap();
    assert_eq!(
        import_legacy_profile(root, id).await.unwrap(),
        ImportOutcome::Imported {
            source: backup,
            domains: 1
        }
    );
    assert_eq!(fs::read_to_string(source).unwrap(), broken);
    assert!(has_profile_state_authority_marker(&db).unwrap());
    fs::remove_file(&db).unwrap();
    assert!(import_legacy_profile(root, id).await.is_err());
}
