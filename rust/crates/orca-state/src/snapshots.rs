//! Versioned snapshot maps keyed by host/environment id (host repo catalogs, remote layouts).
//! Saves only on change and exposes a content ETag so syncs can skip unchanged payloads.
use crate::{
    error::Result,
    store::{ProfileStateStore, WriteResult},
    types::{DomainMutation, domains},
};
use serde_json::Value;
use sha2::{Digest, Sha256};
use std::collections::BTreeMap;

pub type SnapshotMap = BTreeMap<String, Value>;

/// Stable content hash; `serde_json` orders object keys, so equal content gives equal ETags.
pub fn etag(snapshot: &Value) -> String {
    let digest = Sha256::digest(snapshot.to_string().as_bytes());
    digest[..12].iter().map(|b| format!("{b:02x}")).collect()
}

#[derive(Debug, PartialEq, Eq)]
pub enum SyncDecision {
    Unchanged,
    Changed { etag: String },
}

/// Compares a client's ETag with the stored snapshot for `id`.
pub fn sync_decision(
    map: &SnapshotMap,
    id: &str,
    client_etag: Option<&str>,
) -> Option<SyncDecision> {
    let current = etag(map.get(id)?);
    Some(if client_etag == Some(current.as_str()) {
        SyncDecision::Unchanged
    } else {
        SyncDecision::Changed { etag: current }
    })
}

/// `None` forgets the host. Returns whether the map changed (callers save only then).
pub fn set_snapshot(map: &mut SnapshotMap, id: &str, snapshot: Option<Value>) -> bool {
    match snapshot {
        Some(v) if map.get(id) == Some(&v) => false,
        Some(v) => {
            map.insert(id.to_owned(), v);
            true
        }
        None => map.remove(id).is_some(),
    }
}

pub async fn read_host_repo_catalog_snapshots(
    store: &ProfileStateStore,
) -> Result<(i64, SnapshotMap)> {
    read(store, domains::HOST_REPO_CATALOG_SNAPSHOTS).await
}

pub async fn write_host_repo_catalog_snapshots(
    store: &ProfileStateStore,
    expected_revision: i64,
    map: &SnapshotMap,
) -> Result<WriteResult> {
    write(
        store,
        expected_revision,
        domains::HOST_REPO_CATALOG_SNAPSHOTS,
        map,
    )
    .await
}

pub async fn read_remote_layout_snapshots(store: &ProfileStateStore) -> Result<(i64, SnapshotMap)> {
    read(store, domains::REMOTE_LAYOUT_SNAPSHOTS).await
}

pub async fn write_remote_layout_snapshots(
    store: &ProfileStateStore,
    expected_revision: i64,
    map: &SnapshotMap,
) -> Result<WriteResult> {
    write(
        store,
        expected_revision,
        domains::REMOTE_LAYOUT_SNAPSHOTS,
        map,
    )
    .await
}

async fn read(store: &ProfileStateStore, domain: &str) -> Result<(i64, SnapshotMap)> {
    let (rev, mut map) = store.read_domains_json(&[domain]).await?;
    let parsed = match map.remove(domain) {
        Some(raw) => serde_json::from_str(&raw)?,
        None => SnapshotMap::new(),
    };
    Ok((rev, parsed))
}

async fn write(
    store: &ProfileStateStore,
    expected_revision: i64,
    domain: &str,
    map: &SnapshotMap,
) -> Result<WriteResult> {
    store
        .write_domains(
            expected_revision,
            vec![DomainMutation::set_typed(domain, map)?],
        )
        .await
}
