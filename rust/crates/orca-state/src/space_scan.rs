//! Workspace disk-usage scanner (T30). Replaces the Node scan worker: 2-4 blocking threads,
//! cooperative cancel, hardlink/dir dedup by `(dev, ino)`, symlinks and reparse points never followed.
use crate::error::{Error, Result};
use std::{
    collections::HashSet,
    fs, io,
    path::{Path, PathBuf},
    sync::{
        Arc, Condvar, Mutex,
        atomic::{AtomicBool, Ordering},
    },
};

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SpaceTotals {
    pub logical_bytes: u64,
    /// Allocated blocks on Unix (matches `du`); equals logical bytes elsewhere.
    pub allocated_bytes: u64,
    pub files: u64,
    pub dirs: u64,
}

impl SpaceTotals {
    fn add(&mut self, other: &Self) {
        self.logical_bytes += other.logical_bytes;
        self.allocated_bytes += other.allocated_bytes;
        self.files += other.files;
        self.dirs += other.dirs;
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SpaceScanResult {
    pub total: SpaceTotals,
    /// Immediate children of the root with their own totals, largest allocation first.
    pub children: Vec<(String, SpaceTotals)>,
    /// Entries that could not be read (permissions, races); the scan continues past them.
    pub unreadable: u64,
    pub cancelled: bool,
}

#[derive(Debug, Clone, Default)]
pub struct CancelToken(Arc<AtomicBool>);

impl CancelToken {
    pub fn cancel(&self) {
        self.0.store(true, Ordering::Relaxed);
    }
    pub fn is_cancelled(&self) -> bool {
        self.0.load(Ordering::Relaxed)
    }
}

#[derive(Debug, Clone, Copy)]
pub struct SpaceScanOptions {
    /// Clamped to 1..=4 so a scan cannot saturate the disk.
    pub threads: usize,
}

impl Default for SpaceScanOptions {
    fn default() -> Self {
        Self { threads: 3 }
    }
}

struct Shared {
    queue: Mutex<Queue>,
    wake: Condvar,
    seen: Mutex<HashSet<(u64, u64)>>,
    cancel: CancelToken,
}

struct Queue {
    dirs: Vec<(PathBuf, usize)>,
    active: usize,
    totals: Vec<SpaceTotals>,
    unreadable: u64,
}

#[cfg(unix)]
fn identity(meta: &fs::Metadata) -> Option<(u64, u64)> {
    use std::os::unix::fs::MetadataExt;
    Some((meta.dev(), meta.ino()))
}
#[cfg(not(unix))]
fn identity(_: &fs::Metadata) -> Option<(u64, u64)> {
    None
}

#[cfg(unix)]
fn nlink(meta: &fs::Metadata) -> u64 {
    std::os::unix::fs::MetadataExt::nlink(meta)
}
#[cfg(not(unix))]
fn nlink(_: &fs::Metadata) -> u64 {
    1
}

#[cfg(unix)]
fn allocated(meta: &fs::Metadata) -> u64 {
    std::os::unix::fs::MetadataExt::blocks(meta) * 512
}
#[cfg(not(unix))]
fn allocated(meta: &fs::Metadata) -> u64 {
    meta.len()
}

/// Symlinks everywhere; NTFS junctions and mount points are reparse points on Windows.
fn is_link(meta: &fs::Metadata) -> bool {
    #[cfg(windows)]
    let reparse = {
        use std::os::windows::fs::MetadataExt;
        meta.file_attributes() & 0x400 != 0
    };
    #[cfg(not(windows))]
    let reparse = false;
    meta.file_type().is_symlink() || reparse
}

fn scan_dir(shared: &Shared, dir: &Path, top: usize) -> (SpaceTotals, Vec<(PathBuf, usize)>, u64) {
    let mut totals = SpaceTotals::default();
    let mut subdirs = Vec::new();
    let mut unreadable = 0;
    let entries = match fs::read_dir(dir) {
        Ok(e) => e,
        Err(_) => return (totals, subdirs, 1),
    };
    for entry in entries {
        if shared.cancel.is_cancelled() {
            break;
        }
        let Ok(entry) = entry else {
            unreadable += 1;
            continue;
        };
        let Ok(meta) = fs::symlink_metadata(entry.path()) else {
            unreadable += 1;
            continue;
        };
        if is_link(&meta) {
            continue;
        }
        if meta.is_dir() {
            let fresh = identity(&meta).is_none_or(|id| {
                shared
                    .seen
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .insert(id)
            });
            if fresh {
                totals.dirs += 1;
                subdirs.push((entry.path(), top));
            }
        } else if meta.is_file() {
            let fresh = nlink(&meta) <= 1
                || identity(&meta).is_none_or(|id| {
                    shared
                        .seen
                        .lock()
                        .unwrap_or_else(|e| e.into_inner())
                        .insert(id)
                });
            if fresh {
                totals.files += 1;
                totals.logical_bytes += meta.len();
                totals.allocated_bytes += allocated(&meta);
            }
        }
    }
    (totals, subdirs, unreadable)
}

fn worker(shared: &Shared) {
    loop {
        let (dir, top) = {
            let mut q = shared.queue.lock().unwrap_or_else(|e| e.into_inner());
            loop {
                if shared.cancel.is_cancelled() {
                    shared.wake.notify_all();
                    return;
                }
                if let Some(job) = q.dirs.pop() {
                    q.active += 1;
                    break job;
                }
                if q.active == 0 {
                    shared.wake.notify_all();
                    return;
                }
                q = shared.wake.wait(q).unwrap_or_else(|e| e.into_inner());
            }
        };
        let (totals, subdirs, unreadable) = scan_dir(shared, &dir, top);
        let mut q = shared.queue.lock().unwrap_or_else(|e| e.into_inner());
        q.totals[top].add(&totals);
        q.unreadable += unreadable;
        q.dirs.extend(subdirs);
        q.active -= 1;
        shared.wake.notify_all();
    }
}

/// Blocking scan; call from `spawn_blocking` (see [`scan_workspace_space`]).
pub fn scan_blocking(
    root: &Path,
    opts: SpaceScanOptions,
    cancel: &CancelToken,
) -> io::Result<SpaceScanResult> {
    let root_meta = fs::symlink_metadata(root)?;
    if is_link(&root_meta) || !root_meta.is_dir() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "scan root must be a real directory",
        ));
    }
    // Slot 0 holds files directly in the root; slots 1.. hold one child directory each.
    let mut names = vec![String::new()];
    let mut dirs = Vec::new();
    let mut root_totals = SpaceTotals::default();
    let mut unreadable = 0;
    let mut seen = HashSet::new();
    if let Some(id) = identity(&root_meta) {
        seen.insert(id);
    }
    let shared = Shared {
        queue: Mutex::new(Queue {
            dirs: Vec::new(),
            active: 0,
            totals: Vec::new(),
            unreadable: 0,
        }),
        wake: Condvar::new(),
        seen: Mutex::new(seen),
        cancel: cancel.clone(),
    };
    let (own, children, bad) = scan_dir(&shared, root, 0);
    root_totals.add(&own);
    unreadable += bad;
    for (path, _) in children {
        names.push(
            path.file_name()
                .map(|n| n.to_string_lossy().into_owned())
                .unwrap_or_default(),
        );
        dirs.push((path, names.len() - 1));
    }
    {
        let mut q = shared.queue.lock().unwrap_or_else(|e| e.into_inner());
        q.totals = vec![SpaceTotals::default(); names.len()];
        q.totals[0] = root_totals;
        q.dirs = dirs;
    }
    let threads = opts.threads.clamp(1, 4);
    std::thread::scope(|s| {
        for _ in 0..threads {
            s.spawn(|| worker(&shared));
        }
    });
    let q = shared.queue.into_inner().unwrap_or_else(|e| e.into_inner());
    let mut total = SpaceTotals::default();
    q.totals.iter().for_each(|t| total.add(t));
    // Child directory entries themselves were counted into `dirs` of slot 0's scan.
    let mut children: Vec<_> = names.into_iter().zip(q.totals).skip(1).collect::<Vec<_>>();
    children.sort_by(|a, b| {
        b.1.allocated_bytes
            .cmp(&a.1.allocated_bytes)
            .then_with(|| a.0.cmp(&b.0))
    });
    Ok(SpaceScanResult {
        total,
        children,
        unreadable: unreadable + q.unreadable,
        cancelled: cancel.is_cancelled(),
    })
}

pub async fn scan_workspace_space(
    root: PathBuf,
    opts: SpaceScanOptions,
    cancel: CancelToken,
) -> Result<SpaceScanResult> {
    tokio::task::spawn_blocking(move || scan_blocking(&root, opts, &cancel))
        .await
        .map_err(|_| Error::Closed)?
        .map_err(Error::from)
}
