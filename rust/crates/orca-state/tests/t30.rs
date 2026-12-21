use orca_state::{
    ProfileStateStore,
    project_groups::*,
    snapshots::*,
    space_scan::{CancelToken, SpaceScanOptions, scan_blocking, scan_workspace_space},
};
use serde_json::json;
use std::fs;

#[test]
fn group_tree_refuses_cycles_and_reparents_on_delete() {
    let mut g = Vec::new();
    create_group(&mut g, "a", "A", None, "user").unwrap();
    create_group(&mut g, "b", "B", Some("a"), "user").unwrap();
    create_group(&mut g, "c", "C", Some("b"), "user").unwrap();
    assert_eq!(
        create_group(&mut g, "a", "x", None, "user"),
        Err(GroupRefusal::DuplicateId)
    );
    assert_eq!(
        create_group(&mut g, "d", " ", None, "user"),
        Err(GroupRefusal::EmptyName)
    );
    assert_eq!(
        move_group(&mut g, "a", Some("c")),
        Err(GroupRefusal::InvalidParent)
    );
    assert_eq!(
        move_group(&mut g, "a", Some("a")),
        Err(GroupRefusal::InvalidParent)
    );
    set_icon(&mut g, "b", Some("rocket")).unwrap();
    set_collapsed(&mut g, "b", true).unwrap();
    reorder_group(&mut g, "c", Some("a")).unwrap();
    assert_eq!(
        g.iter().map(|x| x.id.as_str()).collect::<Vec<_>>(),
        ["c", "a", "b"]
    );
    assert_eq!(delete_group(&mut g, "b").unwrap(), ["c"]);
    let c = g.iter().find(|x| x.id == "c").unwrap();
    assert_eq!(c.parent_group_id.as_deref(), Some("a"));
}

#[tokio::test]
async fn snapshots_save_only_on_change_and_etag_gates_sync() {
    let tmp = tempfile::tempdir().unwrap();
    let store = ProfileStateStore::open(tmp.path().join("db.sqlite"), "p")
        .await
        .unwrap();
    let mut map = SnapshotMap::new();
    let snap = json!({"repos":[{"id":"r","extra":{"keep":[1,null]}}]});
    assert!(set_snapshot(&mut map, "wsl:Ubuntu", Some(snap.clone())));
    assert!(!set_snapshot(&mut map, "wsl:Ubuntu", Some(snap.clone())));
    let rev = store.revision().await.unwrap();
    write_host_repo_catalog_snapshots(&store, rev, &map)
        .await
        .unwrap();
    let (_, back) = read_host_repo_catalog_snapshots(&store).await.unwrap();
    assert_eq!(back, map);
    let SyncDecision::Changed { etag } = sync_decision(&back, "wsl:Ubuntu", None).unwrap() else {
        panic!("first sync must send the snapshot");
    };
    assert_eq!(
        sync_decision(&back, "wsl:Ubuntu", Some(&etag)),
        Some(SyncDecision::Unchanged)
    );
    assert!(set_snapshot(&mut map, "wsl:Ubuntu", None));
    assert!(!set_snapshot(&mut map, "wsl:Ubuntu", None));
}

#[cfg(unix)]
#[tokio::test]
async fn scan_counts_files_once_skips_symlink_loops_and_honors_cancel() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path().join("ws");
    fs::create_dir_all(root.join("a/deep")).unwrap();
    fs::create_dir_all(root.join("b")).unwrap();
    fs::write(root.join("a/one"), vec![1u8; 1000]).unwrap();
    fs::write(root.join("a/deep/two"), vec![2u8; 3000]).unwrap();
    fs::hard_link(root.join("a/one"), root.join("b/one-link")).unwrap();
    std::os::unix::fs::symlink(&root, root.join("b/loop")).unwrap();
    std::os::unix::fs::symlink(root.join("a/deep/two"), root.join("b/two-link")).unwrap();

    let r = scan_workspace_space(
        root.clone(),
        SpaceScanOptions::default(),
        CancelToken::default(),
    )
    .await
    .unwrap();
    assert_eq!((r.total.files, r.total.logical_bytes), (2, 4000));
    assert_eq!(r.total.dirs, 3);
    assert_eq!(r.children[0].0, "a");

    let token = CancelToken::default();
    token.cancel();
    assert!(
        scan_blocking(&root, SpaceScanOptions::default(), &token)
            .unwrap()
            .cancelled
    );
    assert!(
        scan_blocking(
            &root.join("a/one"),
            SpaceScanOptions::default(),
            &CancelToken::default()
        )
        .is_err()
    );
}
