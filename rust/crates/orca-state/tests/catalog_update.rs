use orca_state::{ProfileStateStore, WorkspaceCatalogSnapshot, WorkspaceCatalogUpdate};
use serde_json::json;

fn add(catalog: &mut WorkspaceCatalogSnapshot, id: &str) -> WorkspaceCatalogUpdate {
    catalog.worktree_meta.insert(id.into(), json!({}));
    WorkspaceCatalogUpdate {
        worktree_meta: Some(catalog.worktree_meta.clone()),
        ..Default::default()
    }
}

#[tokio::test]
async fn a_save_between_read_and_write_keeps_both_changes() {
    let tmp = tempfile::tempdir().unwrap();
    let store = ProfileStateStore::open_profile(tmp.path(), "default")
        .await
        .unwrap();
    let other = ProfileStateStore::open_profile(tmp.path(), "default")
        .await
        .unwrap();
    let mut interrupted = false;

    let saved = store
        .update_workspace_catalog(|catalog| {
            if !std::mem::replace(&mut interrupted, true) {
                // The closure is synchronous, so the other writer runs on its own thread.
                std::thread::scope(|scope| {
                    scope.spawn(|| {
                        tokio::runtime::Runtime::new().unwrap().block_on(async {
                            let mut fresh = other.read_workspace_catalog().await.unwrap();
                            let update = add(&mut fresh, "other");
                            other
                                .write_workspace_catalog(fresh.revision, &update)
                                .await
                                .unwrap();
                        });
                    });
                });
            }
            Ok::<_, ()>(add(catalog, "mine"))
        })
        .await
        .unwrap()
        .unwrap();

    let stored = store.read_workspace_catalog().await.unwrap();
    assert_eq!(
        stored.worktree_meta.keys().collect::<Vec<_>>(),
        ["mine", "other"]
    );
    assert_eq!(saved.revision, stored.revision);
}
