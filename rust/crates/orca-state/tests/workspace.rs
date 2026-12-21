use orca_state::{
    ProfileStateStore, WorkspaceCatalogUpdate,
    workspace::{FieldMask, WorkspaceKind, WorkspaceRegistry, set_meta_flag},
};
use serde_json::{Value, json};
use std::collections::BTreeMap;

fn folder(id: &str, conn: Option<&str>) -> orca_core::models::workspace::FolderWorkspace {
    serde_json::from_value(json!({
        "id": id, "projectGroupId": "g", "name": id, "folderPath": format!("/data/{id}"),
        "connectionId": conn, "isArchived": false, "isUnread": false, "isPinned": false,
        "futureField": {"keep": [1, null]}
    }))
    .unwrap()
}

async fn seeded(dir: &std::path::Path) -> (ProfileStateStore, Value) {
    let store = ProfileStateStore::open(dir.join("db.sqlite"), "p")
        .await
        .unwrap();
    let meta: BTreeMap<String, Value> = [
        (
            "repo::/r/wt".to_owned(),
            json!({"displayName":"wt","comment":"c","linkedPR":7,"unknown":{"a":[1]}}),
        ),
        (
            "vm::/v".to_owned(),
            json!({"displayName":"vm","ephemeralVmCheckoutMode":"clone"}),
        ),
    ]
    .into();
    let update = WorkspaceCatalogUpdate {
        folder_workspaces: Some(vec![folder("f1", None), folder("f2", Some("ssh-1"))]),
        worktree_meta: Some(meta.clone()),
        ..Default::default()
    };
    let rev = store.revision().await.unwrap();
    store.write_workspace_catalog(rev, &update).await.unwrap();
    (store, serde_json::to_value(meta).unwrap())
}

#[tokio::test]
async fn kinds_deltas_and_persistence_keep_every_field() {
    let tmp = tempfile::tempdir().unwrap();
    let (store, meta) = seeded(tmp.path()).await;
    let reg = WorkspaceRegistry::from_catalog(&store.read_workspace_catalog().await.unwrap());

    assert_eq!(reg.get("f1").unwrap().kind, WorkspaceKind::FolderWorkspace);
    assert!(matches!(
        reg.get("f2").unwrap().kind,
        WorkspaceKind::RemoteWorkspace { .. }
    ));
    assert_eq!(
        reg.get("repo::/r/wt").unwrap().kind,
        WorkspaceKind::GitWorktree
    );
    assert_eq!(reg.get("vm::/v").unwrap().kind, WorkspaceKind::EphemeralVm);

    let mut rx = reg.subscribe();
    let mask = reg
        .update("f1", |r| set_meta_flag(r, "isPinned", true))
        .unwrap();
    assert_eq!(mask, FieldMask::PINNED);
    let delta = rx.try_recv().unwrap();
    assert_eq!((delta.id.as_str(), delta.mask), ("f1", FieldMask::PINNED));
    assert!(rx.try_recv().is_err(), "other rows must not emit");
    assert!(
        reg.update("f1", |r| set_meta_flag(r, "isPinned", true))
            .unwrap()
            .is_empty()
    );
    reg.update("repo::/r/wt", |r| set_meta_flag(r, "isArchived", true));

    let res = reg.persist(&store).await.unwrap().unwrap();
    assert!(res.changed);
    assert!(reg.persist(&store).await.unwrap().is_none());

    let cat = store.read_workspace_catalog().await.unwrap();
    let f1 = serde_json::to_value(&cat.folder_workspaces[0]).unwrap();
    assert_eq!(f1["isPinned"], true);
    assert_eq!(f1["futureField"], json!({"keep": [1, null]}));
    assert_eq!(cat.folder_workspaces[1].id, "f2");
    let mut want = meta;
    want["repo::/r/wt"]["isArchived"] = json!(true);
    assert_eq!(serde_json::to_value(&cat.worktree_meta).unwrap(), want);

    assert!(reg.remove("f2"));
    reg.persist(&store).await.unwrap();
    assert_eq!(
        store
            .read_workspace_catalog()
            .await
            .unwrap()
            .folder_workspaces
            .len(),
        1
    );
}

#[tokio::test]
async fn failed_persist_keeps_rows_dirty_for_retry() {
    let tmp = tempfile::tempdir().unwrap();
    let (store, _) = seeded(tmp.path()).await;
    let reg = WorkspaceRegistry::from_catalog(&store.read_workspace_catalog().await.unwrap());
    // Another writer advances the revision, so the registry's expected revision is stale.
    let rev = store.revision().await.unwrap();
    store
        .write_workspace_catalog(
            rev,
            &WorkspaceCatalogUpdate {
                folder_workspaces: Some(vec![folder("f1", None)]),
                ..Default::default()
            },
        )
        .await
        .unwrap();
    reg.update("f1", |r| set_meta_flag(r, "isUnread", true));
    assert!(reg.persist(&store).await.is_err());
    assert!(reg.is_dirty());
}

#[tokio::test]
async fn tab_mutations_archive_and_create_persist_atomically() {
    use orca_state::{
        PersistedWorkspaceSession, TerminalTabRecord,
        session_ops::{TabRefusal, create_tab, reorder_tabs, set_active_tab},
        workspace::FlowRefusal,
    };
    let tmp = tempfile::tempdir().unwrap();
    let (store, _) = seeded(tmp.path()).await;
    let reg = WorkspaceRegistry::from_catalog(&store.read_workspace_catalog().await.unwrap());
    let tab = |id: &str| TerminalTabRecord {
        id: id.into(),
        pty_id: None,
        title: None,
        startup_cwd: None,
        shell_override: None,
        extra: Default::default(),
    };
    let wt = "repo::/r/wt";
    let mut session = PersistedWorkspaceSession {
        active_worktree_id: Some(wt.into()),
        ..Default::default()
    };
    create_tab(&mut session, wt, tab("a"), None, 1).unwrap();
    create_tab(&mut session, wt, tab("b"), None, 1).unwrap();
    assert_eq!(
        create_tab(&mut session, wt, tab("a"), None, 1),
        Err(TabRefusal::Duplicate)
    );
    assert!(reorder_tabs(&mut session, wt, &["b".into()]));
    set_active_tab(&mut session, wt, "a").unwrap();
    assert_eq!(session.active_tab_id.as_deref(), Some("a"));

    // Folder workspace create has no git requirement; duplicates are refused.
    reg.create_folder_workspace(folder("f3", None)).unwrap();
    assert_eq!(
        reg.create_folder_workspace(folder("f3", None)).unwrap_err(),
        FlowRefusal::AlreadyExists
    );
    assert_eq!(
        reg.create_worktree("bad", json!({}), None).unwrap_err(),
        FlowRefusal::InvalidId
    );

    reg.set_archived(wt, true, &mut session, 5).unwrap();
    assert!(session.tabs_by_worktree[wt].is_empty());
    assert_eq!(session.active_tab_id, None);
    assert_eq!(
        create_tab(&mut session, wt, tab("a"), None, 6),
        Err(TabRefusal::Tombstoned)
    );

    let rev = store.revision().await.unwrap();
    let m = orca_state::DomainMutation::set_typed("workspaceSession", &session).unwrap();
    let out = reg.persist_with(&store, vec![m]).await.unwrap().unwrap();
    assert_eq!(
        out.revision,
        rev + 1,
        "catalog and session land in one revision"
    );
    let cat = store.read_workspace_catalog().await.unwrap();
    assert!(cat.folder_workspaces.iter().any(|f| f.id == "f3"));
    assert_eq!(cat.worktree_meta[wt]["isArchived"], true);
    let (_, saved) = store.read_workspace_session().await.unwrap();
    assert!(
        saved
            .unwrap()
            .extra
            .contains_key("closedTerminalTabTombstonesByTabId")
    );
}
