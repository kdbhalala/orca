//! Workspace domain model (T29): git worktrees, folder workspaces, remote workspaces and
//! ephemeral VMs share one id-keyed registry. Updates touch one entry and emit one
//! `(id, FieldMask)` delta; persistence rewrites only the catalog domains that hold dirty rows.
use crate::{
    error::Result,
    store::{ProfileStateStore, WriteResult},
    types::{WorkspaceCatalogSnapshot, WorkspaceCatalogUpdate},
};
use orca_core::models::workspace::FolderWorkspace;
use serde_json::{Map, Value};
use std::{
    collections::{BTreeMap, HashMap, HashSet},
    sync::{Arc, Mutex, MutexGuard},
};
use tokio::sync::{broadcast, watch};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct FieldMask(pub u8);

impl FieldMask {
    pub const NAME: Self = Self(1);
    pub const PATH: Self = Self(1 << 1);
    pub const ARCHIVED: Self = Self(1 << 2);
    pub const UNREAD: Self = Self(1 << 3);
    pub const PINNED: Self = Self(1 << 4);
    pub const KIND: Self = Self(1 << 5);
    /// Fields the view does not model (unknown JSON keys, links, status).
    pub const META: Self = Self(1 << 6);
    pub const ALL: Self = Self(0x7f);

    pub fn contains(self, other: Self) -> bool {
        self.0 & other.0 == other.0
    }
    pub fn is_empty(self) -> bool {
        self.0 == 0
    }
}

impl std::ops::BitOr for FieldMask {
    type Output = Self;
    fn bitor(self, rhs: Self) -> Self {
        Self(self.0 | rhs.0)
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum WorkspaceKind {
    GitWorktree,
    FolderWorkspace,
    RemoteWorkspace { connection_id: String },
    EphemeralVm,
}

/// Immutable view handed to subscribers. IDs stay exactly as persisted (host-qualified).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Workspace {
    pub id: String,
    pub kind: WorkspaceKind,
    pub name: String,
    pub path: Option<String>,
    pub archived: bool,
    pub unread: bool,
    pub pinned: bool,
    pub host_id: Option<String>,
}

/// Persisted form kept alongside the view so unknown fields round-trip.
#[derive(Debug, Clone, PartialEq)]
pub enum RawWorkspace {
    Folder(Box<FolderWorkspace>),
    Worktree {
        meta: Value,
        /// Connection of the owning repo, when remote.
        connection_id: Option<String>,
    },
}

fn str_of(v: &Value, key: &str) -> Option<String> {
    v.get(key).and_then(Value::as_str).map(str::to_owned)
}
fn flag_of(v: &Value, key: &str) -> bool {
    v.get(key).and_then(Value::as_bool).unwrap_or(false)
}

fn project(id: &str, raw: &RawWorkspace) -> Workspace {
    match raw {
        RawWorkspace::Folder(f) => {
            let connection = f.connection_id.clone().flatten();
            Workspace {
                id: id.to_owned(),
                kind: connection.map_or(WorkspaceKind::FolderWorkspace, |connection_id| {
                    WorkspaceKind::RemoteWorkspace { connection_id }
                }),
                name: f.name.clone(),
                path: Some(f.folder_path.clone()),
                archived: f.is_archived,
                unread: f.is_unread,
                pinned: f.is_pinned,
                host_id: f.execution_host_id.clone().flatten().map(|h| {
                    serde_json::to_value(h)
                        .ok()
                        .and_then(|v| v.as_str().map(str::to_owned))
                        .unwrap_or_default()
                }),
            }
        }
        RawWorkspace::Worktree {
            meta,
            connection_id,
        } => {
            let kind = if meta.get("ephemeralVmCheckoutMode").is_some() {
                WorkspaceKind::EphemeralVm
            } else if let Some(connection_id) = connection_id {
                WorkspaceKind::RemoteWorkspace {
                    connection_id: connection_id.clone(),
                }
            } else {
                WorkspaceKind::GitWorktree
            };
            Workspace {
                id: id.to_owned(),
                kind,
                name: str_of(meta, "displayName").unwrap_or_default(),
                path: orca_core::ids::WorktreeId::split_raw(id).map(|p| p.worktree_path),
                archived: flag_of(meta, "isArchived"),
                unread: flag_of(meta, "isUnread"),
                pinned: flag_of(meta, "isPinned"),
                host_id: str_of(meta, "hostId"),
            }
        }
    }
}

fn diff(old: &Workspace, new: &Workspace, raw_changed: bool) -> FieldMask {
    let mut mask = FieldMask::default();
    let checks = [
        (old.name != new.name, FieldMask::NAME),
        (old.path != new.path, FieldMask::PATH),
        (old.archived != new.archived, FieldMask::ARCHIVED),
        (old.unread != new.unread, FieldMask::UNREAD),
        (old.pinned != new.pinned, FieldMask::PINNED),
        (old.kind != new.kind, FieldMask::KIND),
    ];
    for (changed, bit) in checks {
        if changed {
            mask = mask | bit;
        }
    }
    if mask.is_empty() && raw_changed {
        mask = FieldMask::META;
    }
    mask
}

#[derive(Debug, Clone)]
pub struct WorkspaceDelta {
    pub id: String,
    pub mask: FieldMask,
    /// `None` when the workspace was removed.
    pub workspace: Option<Arc<Workspace>>,
}

struct Entry {
    raw: RawWorkspace,
    view: Arc<Workspace>,
}

#[derive(Default)]
struct Inner {
    entries: HashMap<String, Entry>,
    folder_order: Vec<String>,
    worktree_order: Vec<String>,
    dirty: HashSet<String>,
    removed_any: bool,
    /// Catalog revision the registry was loaded from or last persisted at.
    revision: i64,
}

pub struct WorkspaceRegistry {
    inner: Mutex<Inner>,
    deltas: broadcast::Sender<WorkspaceDelta>,
    version: watch::Sender<u64>,
}

impl Default for WorkspaceRegistry {
    fn default() -> Self {
        Self::new()
    }
}

impl WorkspaceRegistry {
    pub fn new() -> Self {
        Self {
            inner: Mutex::new(Inner::default()),
            deltas: broadcast::channel(4096).0,
            version: watch::channel(0).0,
        }
    }

    fn lock(&self) -> MutexGuard<'_, Inner> {
        self.inner.lock().unwrap_or_else(|e| e.into_inner())
    }

    pub fn from_catalog(catalog: &WorkspaceCatalogSnapshot) -> Self {
        let registry = Self::new();
        {
            let mut inner = registry.lock();
            inner.revision = catalog.revision;
            let connections: HashMap<&str, &str> = catalog
                .repos
                .iter()
                .filter_map(|r| Some((r.id.as_str(), r.connection_id.as_ref()?.as_deref()?)))
                .collect();
            for folder in &catalog.folder_workspaces {
                let id = folder.id.clone();
                inner.folder_order.push(id.clone());
                put(
                    &mut inner,
                    id,
                    RawWorkspace::Folder(Box::new(folder.clone())),
                );
            }
            for (id, meta) in &catalog.worktree_meta {
                let connection_id = orca_core::ids::WorktreeId::split_raw(id)
                    .and_then(|p| connections.get(p.repo_id.as_str()).map(|c| (*c).to_owned()));
                inner.worktree_order.push(id.clone());
                put(
                    &mut inner,
                    id.clone(),
                    RawWorkspace::Worktree {
                        meta: meta.clone(),
                        connection_id,
                    },
                );
            }
        }
        registry
    }

    pub fn subscribe(&self) -> broadcast::Receiver<WorkspaceDelta> {
        self.deltas.subscribe()
    }

    /// Bumps once per applied change; cheap "something changed" signal for UI/RPC.
    pub fn watch_version(&self) -> watch::Receiver<u64> {
        self.version.subscribe()
    }

    pub fn get(&self, id: &str) -> Option<Arc<Workspace>> {
        self.lock().entries.get(id).map(|e| e.view.clone())
    }

    pub fn len(&self) -> usize {
        self.lock().entries.len()
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    pub fn list(&self) -> Vec<Arc<Workspace>> {
        let inner = self.lock();
        let mut all: Vec<_> = inner.entries.values().map(|e| e.view.clone()).collect();
        all.sort_by(|a, b| a.id.cmp(&b.id));
        all
    }

    fn emit(&self, delta: WorkspaceDelta) {
        self.version.send_modify(|v| *v += 1);
        let _ = self.deltas.send(delta);
    }

    /// Mutates one entry; returns the changed fields (empty mask: nothing changed).
    pub fn update(&self, id: &str, f: impl FnOnce(&mut RawWorkspace)) -> Option<FieldMask> {
        let delta = {
            let mut inner = self.lock();
            let entry = inner.entries.get_mut(id)?;
            let before = entry.raw.clone();
            f(&mut entry.raw);
            let raw_changed = entry.raw != before;
            let view = Arc::new(project(id, &entry.raw));
            let mask = diff(&entry.view, &view, raw_changed);
            if mask.is_empty() {
                return Some(mask);
            }
            entry.view = view.clone();
            inner.dirty.insert(id.to_owned());
            WorkspaceDelta {
                id: id.to_owned(),
                mask,
                workspace: Some(view),
            }
        };
        let mask = delta.mask;
        self.emit(delta);
        Some(mask)
    }

    /// Inserts or replaces a workspace; replacing diffs against the old view.
    pub fn upsert(&self, id: &str, raw: RawWorkspace) -> FieldMask {
        let delta = {
            let mut inner = self.lock();
            let view = Arc::new(project(id, &raw));
            let mask = match inner.entries.get(id) {
                Some(old) => diff(&old.view, &view, old.raw != raw),
                None => FieldMask::ALL,
            };
            if mask.is_empty() {
                return mask;
            }
            if !inner.entries.contains_key(id) {
                match raw {
                    RawWorkspace::Folder(_) => inner.folder_order.push(id.to_owned()),
                    RawWorkspace::Worktree { .. } => inner.worktree_order.push(id.to_owned()),
                }
            }
            inner.entries.insert(
                id.to_owned(),
                Entry {
                    raw,
                    view: view.clone(),
                },
            );
            inner.dirty.insert(id.to_owned());
            WorkspaceDelta {
                id: id.to_owned(),
                mask,
                workspace: Some(view),
            }
        };
        let mask = delta.mask;
        self.emit(delta);
        mask
    }

    pub fn remove(&self, id: &str) -> bool {
        {
            let mut inner = self.lock();
            if inner.entries.remove(id).is_none() {
                return false;
            }
            inner.folder_order.retain(|x| x != id);
            inner.worktree_order.retain(|x| x != id);
            inner.dirty.remove(id);
            inner.removed_any = true;
        }
        self.emit(WorkspaceDelta {
            id: id.to_owned(),
            mask: FieldMask::ALL,
            workspace: None,
        });
        true
    }

    pub fn is_dirty(&self) -> bool {
        let inner = self.lock();
        !inner.dirty.is_empty() || inner.removed_any
    }

    /// Writes only the domains holding dirty or removed rows, in one revisioned transaction.
    pub async fn persist(&self, store: &ProfileStateStore) -> Result<Option<WriteResult>> {
        let (update, expected, taken, removed) = {
            let mut inner = self.lock();
            if inner.dirty.is_empty() && !inner.removed_any {
                return Ok(None);
            }
            let taken = std::mem::take(&mut inner.dirty);
            let removed = std::mem::take(&mut inner.removed_any);
            let mut update = WorkspaceCatalogUpdate::default();
            let touches = |is_folder: bool| {
                taken.iter().any(|id| {
                    matches!(
                        (&inner.entries[id].raw, is_folder),
                        (RawWorkspace::Folder(_), true) | (RawWorkspace::Worktree { .. }, false)
                    )
                })
            };
            if removed || touches(true) {
                update.folder_workspaces = Some(
                    inner
                        .folder_order
                        .iter()
                        .filter_map(|id| match &inner.entries[id].raw {
                            RawWorkspace::Folder(f) => Some((**f).clone()),
                            _ => None,
                        })
                        .collect(),
                );
            }
            if removed || touches(false) {
                let mut map = BTreeMap::new();
                for id in &inner.worktree_order {
                    if let RawWorkspace::Worktree { meta, .. } = &inner.entries[id].raw {
                        map.insert(id.clone(), meta.clone());
                    }
                }
                update.worktree_meta = Some(map);
            }
            (update, inner.revision, taken, removed)
        };
        match store.write_workspace_catalog(expected, &update).await {
            Ok(result) => {
                self.lock().revision = result.revision;
                Ok(Some(result))
            }
            Err(e) => {
                let mut inner = self.lock();
                inner.dirty.extend(taken);
                inner.removed_any |= removed;
                Err(e)
            }
        }
    }
}

fn put(inner: &mut Inner, id: String, raw: RawWorkspace) {
    let view = Arc::new(project(&id, &raw));
    inner.entries.insert(id, Entry { raw, view });
}

/// Builds a `meta` object patch helper for callers that flip one flag.
pub fn set_meta_flag(raw: &mut RawWorkspace, key: &str, value: bool) {
    match raw {
        RawWorkspace::Worktree { meta, .. } => {
            if let Some(obj) = meta.as_object_mut() {
                obj.insert(key.to_owned(), Value::Bool(value));
            } else {
                let mut obj = Map::new();
                obj.insert(key.to_owned(), Value::Bool(value));
                *meta = Value::Object(obj);
            }
        }
        RawWorkspace::Folder(f) => match key {
            "isArchived" => f.is_archived = value,
            "isUnread" => f.is_unread = value,
            "isPinned" => f.is_pinned = value,
            _ => {
                f.extra.insert(key.to_owned(), Value::Bool(value));
            }
        },
    }
}
