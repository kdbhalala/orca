//! Shared in-process file watcher manager with root deduplication and bounded queues (T25).
//!
//! Ported from `native/orca-sidecar` (kept untouched so its standalone build/tests stay intact).
//! Uses `notify::RecommendedWatcher` (FSEvents on macOS, inotify on Linux, ReadDirectoryChangesW
//! on Windows) with Orca's path-string filtering, macOS `FileVersion`/`PathCache` xattr echo
//! suppression, bounded per-subscriber queues, and a single shared Tokio coalescer task.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use notify::event::{MetadataKind, ModifyKind, RenameMode};
use notify::{Config, Event, EventKind, RecommendedWatcher, RecursiveMode, Watcher};
use tokio::sync::mpsc;

use crate::watch::filter::{WatchFilter, paths_equal_clean, root_dedupe_key};
#[cfg(target_os = "macos")]
use crate::watch::path_cache::PathCache;
use crate::watch::types::{
    DeliveryHealthState, FsChangeEvent, FsChangeKind, MAX_PENDING_EVENT_BATCHES, WatchError,
    WatchOptions,
};

#[cfg(target_os = "macos")]
const MAX_TRACKED_FILE_VERSIONS: usize = 2_048;

#[cfg(target_os = "macos")]
#[derive(Clone, Copy, PartialEq, Eq)]
struct FileVersion {
    identity: (u64, u64),
    size: u64,
    mtime: (i64, i64),
    mode: u32,
    owner: (u32, u32),
}

struct Subscriber {
    id: u64,
    filter: Arc<WatchFilter>,
    include_dir_meta: bool,
    tx: mpsc::Sender<Vec<FsChangeEvent>>,
    overflow_pending: Arc<AtomicBool>,
}

struct RawEventBatch {
    events: Vec<FsChangeEvent>,
    overflow: bool,
}

struct RootState {
    canonical_root: PathBuf,
    raw_watcher: Option<RecommendedWatcher>,
    subscribers: Vec<Subscriber>,
    stop: Arc<AtomicBool>,
    coalesce_window: Duration,
    include_dir_meta: Arc<AtomicBool>,
}

#[derive(Default)]
struct PendingRootEvents {
    events: HashMap<String, FsChangeEvent>,
    overflow: bool,
}

impl PendingRootEvents {
    fn merge(&mut self, ev: FsChangeEvent) {
        if ev.kind == FsChangeKind::Overflow {
            self.events.clear();
            self.overflow = true;
            return;
        }
        if self.overflow {
            return;
        }
        if let Some(existing) = self.events.get_mut(&ev.absolute_path) {
            // Preserve create/delete over a trailing update in the same coalescing window.
            if matches!(existing.kind, FsChangeKind::Create | FsChangeKind::Delete)
                && ev.kind == FsChangeKind::Update
            {
                if existing.kind == FsChangeKind::Create && ev.is_directory.is_some() {
                    existing.is_directory = ev.is_directory;
                }
                return;
            }
            *existing = ev;
        } else {
            self.events.insert(ev.absolute_path.clone(), ev);
        }
    }

    fn take(&mut self) -> RawEventBatch {
        let overflow = self.overflow;
        self.overflow = false;
        let events = if overflow {
            self.events.clear();
            Vec::new()
        } else {
            self.events.drain().map(|(_, ev)| ev).collect()
        };
        RawEventBatch { events, overflow }
    }
}

/// Shared watcher registry guaranteeing at most one OS watcher per canonicalized root path.
#[derive(Clone)]
pub struct WatchManager {
    inner: Arc<Mutex<ManagerInner>>,
    next_sub_id: Arc<AtomicU64>,
    health: Arc<Mutex<DeliveryHealthState>>,
}

struct ManagerInner {
    roots: HashMap<String, Arc<Mutex<RootState>>>,
}

impl Default for WatchManager {
    fn default() -> Self {
        Self::new()
    }
}

impl WatchManager {
    pub fn new() -> Self {
        Self {
            inner: Arc::new(Mutex::new(ManagerInner {
                roots: HashMap::new(),
            })),
            next_sub_id: Arc::new(AtomicU64::new(1)),
            health: Arc::new(Mutex::new(DeliveryHealthState::Unknown)),
        }
    }

    /// Subscribes to `root` with Orca's default `WATCHER_IGNORE_DIRS` exclusions.
    pub fn watch_default(&self, root: impl Into<PathBuf>) -> Result<WatchSubscription, WatchError> {
        self.watch(root, WatchOptions::with_default_ignores())
    }

    /// Subscribes to `root`, reusing the existing OS watcher if `root` is already watched.
    pub fn watch(
        &self,
        root: impl Into<PathBuf>,
        options: WatchOptions,
    ) -> Result<WatchSubscription, WatchError> {
        let root_path = root.into();
        let meta = std::fs::metadata(&root_path)
            .map_err(|_| WatchError::RootNotFound(root_path.display().to_string()))?;
        if !meta.is_dir() {
            return Err(WatchError::NotADirectory(root_path.display().to_string()));
        }

        let canonical_root = crate::ops::path_guard::canonicalize_clean(&root_path);
        let key = root_dedupe_key(&canonical_root);
        let filter = Arc::new(WatchFilter::new(canonical_root.clone(), &options)?);
        let sub_id = self.next_sub_id.fetch_add(1, Ordering::Relaxed);
        let (tx, rx) = mpsc::channel(MAX_PENDING_EVENT_BATCHES);
        let overflow_pending = Arc::new(AtomicBool::new(false));

        let subscriber = Subscriber {
            id: sub_id,
            filter,
            include_dir_meta: options.include_directory_metadata,
            tx,
            overflow_pending,
        };

        let mut inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());

        if let Some(root_arc) = inner.roots.get(&key) {
            let mut root_state = root_arc.lock().unwrap_or_else(|e| e.into_inner());
            if options.include_directory_metadata {
                root_state.include_dir_meta.store(true, Ordering::Release);
            }
            root_state.subscribers.push(subscriber);
            let sub_count_window = Duration::from_millis(options.coalesce_window_ms);
            if sub_count_window < root_state.coalesce_window {
                root_state.coalesce_window = sub_count_window;
            }
            return Ok(WatchSubscription {
                manager: self.clone(),
                key,
                sub_id,
                canonical_root,
                rx,
                closed: false,
            });
        }

        let stop = Arc::new(AtomicBool::new(false));
        let pending = Arc::new(Mutex::new(PendingRootEvents::default()));
        let flush_scheduled = Arc::new(AtomicBool::new(false));
        let include_dir_meta = Arc::new(AtomicBool::new(options.include_directory_metadata));

        let root_arc = Arc::new(Mutex::new(RootState {
            canonical_root: canonical_root.clone(),
            raw_watcher: None,
            subscribers: vec![subscriber],
            stop: stop.clone(),
            coalesce_window: Duration::from_millis(options.coalesce_window_ms),
            include_dir_meta: include_dir_meta.clone(),
        }));

        let raw_watcher = create_os_watcher(
            canonical_root.clone(),
            root_arc.clone(),
            stop,
            pending,
            flush_scheduled,
            self.health.clone(),
            include_dir_meta,
        )?;

        {
            let mut root_state = root_arc.lock().unwrap_or_else(|e| e.into_inner());
            root_state.raw_watcher = Some(raw_watcher);
        }
        inner.roots.insert(key.clone(), root_arc);

        Ok(WatchSubscription {
            manager: self.clone(),
            key,
            sub_id,
            canonical_root,
            rx,
            closed: false,
        })
    }

    /// Number of active OS watchers currently held (equals unique watched roots).
    pub fn active_root_count(&self) -> usize {
        self.inner
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .roots
            .len()
    }

    /// Number of subscribers sharing the watcher for `root`.
    pub fn subscriber_count(&self, root: &Path) -> usize {
        let key = root_dedupe_key(root);
        let inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        inner
            .roots
            .get(&key)
            .map(|r| {
                r.lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .subscribers
                    .len()
            })
            .unwrap_or(0)
    }

    pub fn delivery_health(&self) -> DeliveryHealthState {
        *self.health.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn unsubscribe(&self, key: &str, sub_id: u64) {
        let to_drop = {
            let mut inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
            let mut remove_root = false;
            if let Some(root_arc) = inner.roots.get(key) {
                let mut root_state = root_arc.lock().unwrap_or_else(|e| e.into_inner());
                root_state.subscribers.retain(|s| s.id != sub_id);
                if root_state.subscribers.is_empty() {
                    root_state.stop.store(true, Ordering::Release);
                    remove_root = true;
                }
            }
            if remove_root {
                inner.roots.remove(key)
            } else {
                None
            }
        };
        if let Some(root_arc) = to_drop {
            // Drop OS watcher outside manager lock so teardown never stalls other roots.
            let watcher = root_arc
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .raw_watcher
                .take();
            drop(watcher);
        }
    }
}

/// Active subscription handle; dropping it unsubscribes and tears down unused OS watchers.
pub struct WatchSubscription {
    manager: WatchManager,
    key: String,
    sub_id: u64,
    canonical_root: PathBuf,
    rx: mpsc::Receiver<Vec<FsChangeEvent>>,
    closed: bool,
}

impl WatchSubscription {
    pub fn root(&self) -> &Path {
        &self.canonical_root
    }

    /// Receives the next coalesced batch of events, or `None` once closed.
    pub async fn recv(&mut self) -> Option<Vec<FsChangeEvent>> {
        self.rx.recv().await
    }

    /// Non-blocking receive for tests or polling loops.
    pub fn try_recv(&mut self) -> Result<Vec<FsChangeEvent>, mpsc::error::TryRecvError> {
        self.rx.try_recv()
    }

    pub fn close(mut self) {
        if !self.closed {
            self.closed = true;
            self.manager.unsubscribe(&self.key, self.sub_id);
        }
    }
}

impl Drop for WatchSubscription {
    fn drop(&mut self) {
        if !self.closed {
            self.closed = true;
            self.manager.unsubscribe(&self.key, self.sub_id);
        }
    }
}

fn create_os_watcher(
    canonical_root: PathBuf,
    root_arc: Arc<Mutex<RootState>>,
    stop: Arc<AtomicBool>,
    pending: Arc<Mutex<PendingRootEvents>>,
    flush_scheduled: Arc<AtomicBool>,
    health: Arc<Mutex<DeliveryHealthState>>,
    include_dir_meta: Arc<AtomicBool>,
) -> Result<RecommendedWatcher, WatchError> {
    let runtime_handle = tokio::runtime::Handle::try_current().ok();
    let cb_root = canonical_root.clone();
    #[cfg(target_os = "macos")]
    let mut versions = PathCache::<FileVersion>::new(MAX_TRACKED_FILE_VERSIONS);

    let mut watcher = RecommendedWatcher::new(
        move |res: notify::Result<Event>| {
            if stop.load(Ordering::Acquire) {
                return;
            }
            if let Ok(mut h) = health.lock() {
                *h = DeliveryHealthState::Healthy;
            }
            let mut batch = Vec::new();
            let mut overflow = false;

            match res {
                Ok(event) => {
                    if event.need_rescan() {
                        #[cfg(target_os = "macos")]
                        versions.clear();
                        overflow = true;
                    } else {
                        for (idx, path) in event.paths.iter().enumerate() {
                            if paths_equal_clean(path, &cb_root) {
                                if matches!(
                                    event.kind,
                                    EventKind::Create(_)
                                        | EventKind::Remove(_)
                                        | EventKind::Modify(ModifyKind::Name(_))
                                ) {
                                    overflow = true;
                                }
                                continue;
                            }
                            let Some(mut kind) =
                                normalize_event_kind(&event.kind, idx, event.paths.len())
                            else {
                                continue;
                            };

                            let want_dir_meta = include_dir_meta.load(Ordering::Acquire);
                            #[cfg(target_os = "macos")]
                            let is_directory = match probe_macos_path(
                                path,
                                want_dir_meta,
                                &event.kind,
                                &mut versions,
                            ) {
                                ProbeOutcome::Unchanged => continue,
                                ProbeOutcome::NotFound => {
                                    kind = FsChangeKind::Delete;
                                    None
                                }
                                ProbeOutcome::Error => {
                                    overflow = true;
                                    continue;
                                }
                                ProbeOutcome::Exists { is_dir } => {
                                    if kind == FsChangeKind::Delete {
                                        kind = FsChangeKind::Update;
                                    } else if kind == FsChangeKind::Rename {
                                        kind = FsChangeKind::Create;
                                    }
                                    if want_dir_meta { Some(is_dir) } else { None }
                                }
                            };

                            #[cfg(not(target_os = "macos"))]
                            let is_directory = if want_dir_meta && kind != FsChangeKind::Delete {
                                std::fs::metadata(path).ok().map(|m| m.is_dir())
                            } else {
                                None
                            };

                            batch.push(FsChangeEvent {
                                kind,
                                absolute_path: path.to_string_lossy().into_owned(),
                                old_absolute_path: None,
                                is_directory,
                            });
                        }
                    }
                }
                Err(_) => {
                    #[cfg(target_os = "macos")]
                    versions.clear();
                    overflow = true;
                }
            }

            if batch.is_empty() && !overflow {
                return;
            }

            let window = {
                let mut p = pending.lock().unwrap_or_else(|e| e.into_inner());
                if overflow {
                    p.merge(FsChangeEvent::overflow(
                        cb_root.to_string_lossy().into_owned(),
                    ));
                } else {
                    for ev in batch {
                        p.merge(ev);
                    }
                }
                root_arc
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .coalesce_window
            };

            if flush_scheduled
                .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
                .is_ok()
            {
                let flush_root = root_arc.clone();
                let flush_pending = pending.clone();
                let flush_flag = flush_scheduled.clone();
                let flush_stop = stop.clone();

                if let Some(ref handle) = runtime_handle {
                    handle.spawn(async move {
                        if !window.is_zero() {
                            tokio::time::sleep(window).await;
                        }
                        flush_flag.store(false, Ordering::Release);
                        if !flush_stop.load(Ordering::Acquire) {
                            flush_root_batch(&flush_root, &flush_pending);
                        }
                    });
                } else {
                    flush_flag.store(false, Ordering::Release);
                    flush_root_batch(&flush_root, &flush_pending);
                }
            }
        },
        Config::default(),
    )
    .map_err(|err| WatchError::Backend(err.to_string()))?;

    watcher
        .watch(&canonical_root, RecursiveMode::Recursive)
        .map_err(|err| WatchError::Backend(err.to_string()))?;

    Ok(watcher)
}

fn flush_root_batch(root_arc: &Mutex<RootState>, pending: &Mutex<PendingRootEvents>) {
    let batch = pending.lock().unwrap_or_else(|e| e.into_inner()).take();
    if !batch.overflow && batch.events.is_empty() {
        return;
    }

    let root_state = root_arc.lock().unwrap_or_else(|e| e.into_inner());
    let root_path_str = root_state.canonical_root.to_string_lossy().into_owned();

    for sub in &root_state.subscribers {
        if batch.overflow || sub.overflow_pending.swap(false, Ordering::AcqRel) {
            let overflow_batch = vec![FsChangeEvent::overflow(root_path_str.clone())];
            if sub.tx.try_send(overflow_batch).is_err() {
                sub.overflow_pending.store(true, Ordering::Release);
            }
            continue;
        }

        let mut filtered: Vec<FsChangeEvent> = batch
            .events
            .iter()
            .filter(|ev| sub.filter.should_emit(Path::new(&ev.absolute_path)))
            .map(|ev| {
                let mut cloned = ev.clone();
                if !sub.include_dir_meta {
                    cloned.is_directory = None;
                }
                cloned
            })
            .collect();

        if filtered.is_empty() {
            continue;
        }

        if filtered.len() > MAX_PENDING_EVENT_BATCHES * 200 {
            filtered.clear();
            filtered.push(FsChangeEvent::overflow(root_path_str.clone()));
        }

        if let Err(mpsc::error::TrySendError::Full(_)) = sub.tx.try_send(filtered) {
            sub.overflow_pending.store(true, Ordering::Release);
        }
    }
}

fn normalize_event_kind(
    kind: &EventKind,
    path_index: usize,
    path_count: usize,
) -> Option<FsChangeKind> {
    match kind {
        EventKind::Create(_) => Some(FsChangeKind::Create),
        EventKind::Remove(_) => Some(FsChangeKind::Delete),
        EventKind::Modify(ModifyKind::Name(RenameMode::From)) => Some(FsChangeKind::Delete),
        EventKind::Modify(ModifyKind::Name(RenameMode::To)) => Some(FsChangeKind::Create),
        EventKind::Modify(ModifyKind::Name(RenameMode::Both)) if path_count == 2 => {
            if path_index == 0 {
                Some(FsChangeKind::Delete)
            } else {
                Some(FsChangeKind::Create)
            }
        }
        EventKind::Modify(ModifyKind::Name(_)) => Some(FsChangeKind::Rename),
        EventKind::Modify(ModifyKind::Metadata(MetadataKind::Extended | MetadataKind::Other)) => {
            None
        }
        EventKind::Modify(_) => Some(FsChangeKind::Update),
        _ => None,
    }
}

#[cfg(target_os = "macos")]
enum ProbeOutcome {
    Exists { is_dir: bool },
    NotFound,
    Error,
    Unchanged,
}

#[cfg(target_os = "macos")]
fn probe_macos_path(
    path: &Path,
    include_dir_meta: bool,
    kind: &EventKind,
    versions: &mut PathCache<FileVersion>,
) -> ProbeOutcome {
    use std::os::unix::fs::MetadataExt;
    match std::fs::symlink_metadata(path) {
        Ok(lmeta) => {
            let is_dir = if include_dir_meta && lmeta.file_type().is_symlink() {
                std::fs::metadata(path).is_ok_and(|m| m.is_dir())
            } else {
                lmeta.is_dir()
            };
            let identity = (lmeta.dev(), lmeta.ino());
            let is_root_change =
                matches!(kind, EventKind::Modify(ModifyKind::Name(RenameMode::From)));
            let structural = matches!(
                kind,
                EventKind::Modify(ModifyKind::Name(_)) | EventKind::Remove(_)
            );
            if lmeta.is_file() {
                let version = FileVersion {
                    identity,
                    size: lmeta.len(),
                    mtime: (lmeta.mtime(), lmeta.mtime_nsec()),
                    mode: lmeta.mode(),
                    owner: (lmeta.uid(), lmeta.gid()),
                };
                let prev = versions.insert(&path.to_string_lossy(), version);
                if !is_root_change && version.mtime.1 != 0 && prev == Some(version) {
                    return ProbeOutcome::Unchanged;
                }
            } else if structural {
                versions.remove_subtree(&path.to_string_lossy());
            }
            ProbeOutcome::Exists { is_dir }
        }
        Err(err) => {
            versions.remove_subtree(&path.to_string_lossy());
            if err.kind() == std::io::ErrorKind::NotFound {
                ProbeOutcome::NotFound
            } else {
                ProbeOutcome::Error
            }
        }
    }
}
