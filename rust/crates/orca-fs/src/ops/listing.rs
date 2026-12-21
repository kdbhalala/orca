//! Directory listing, natural numeric sorting, `stat`, and batched existence checks (T26).

use std::cmp::Ordering;
use std::collections::HashSet;
use std::path::Path;
use std::time::{SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};

use crate::ops::FsError;
use crate::ops::path_guard::{ResolveOptions, WorkspacePathGuard};

// TODO(T02): move to orca-core
/// Entry returned by directory listings, matching Orca's `DirEntry` contract.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DirEntry {
    pub name: String,
    pub is_directory: bool,
    pub is_symlink: bool,
}

// TODO(T02): move to orca-core
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum FileEntryType {
    File,
    Directory,
}

// TODO(T02): move to orca-core
/// File metadata returned by `stat`, matching Orca's `LocalFilesystemProvider.stat`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FileStat {
    pub size: u64,
    #[serde(rename = "type")]
    pub entry_type: FileEntryType,
    pub mtime: f64,
    pub ctime_ms: f64,
    pub mode: u32,
    pub is_symlink: bool,
}

/// Options controlling directory listing pagination and filtering.
#[derive(Debug, Clone, Default)]
pub struct ListDirOptions {
    /// Follow symlinks when deciding `is_directory` (only authorized targets are followed).
    pub follow_symlinks: bool,
    /// Skip entries whose filename matches any entry in this set.
    pub ignore_names: HashSet<String>,
    /// Start index into the sorted entry list.
    pub offset: usize,
    /// Maximum number of entries to return (`None` returns all entries).
    pub max_entries: Option<usize>,
}

/// Result of a paginated directory listing.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ListDirResult {
    pub entries: Vec<DirEntry>,
    pub total: usize,
    pub truncated: bool,
}

/// Allocation-free natural numeric comparison matching Orca's Explorer ordering (`file2` < `file10`).
pub fn compare_file_names(a: &str, b: &str) -> Ordering {
    let ab = a.as_bytes();
    let bb = b.as_bytes();
    let mut ai = 0usize;
    let mut bi = 0usize;

    while ai < ab.len() && bi < bb.len() {
        let ac = ab[ai];
        let bc = bb[bi];

        if ac.is_ascii_digit() && bc.is_ascii_digit() {
            // Compare numeric runs without parsing into fixed integers so arbitrarily long runs work.
            let a_start = ai;
            let b_start = bi;
            while ai < ab.len() && ab[ai].is_ascii_digit() {
                ai += 1;
            }
            while bi < bb.len() && bb[bi].is_ascii_digit() {
                bi += 1;
            }
            let a_trim = trim_leading_zeros(&ab[a_start..ai]);
            let b_trim = trim_leading_zeros(&bb[b_start..bi]);
            match a_trim.len().cmp(&b_trim.len()) {
                Ordering::Equal => match a_trim.cmp(b_trim) {
                    Ordering::Equal => continue,
                    ord => return ord,
                },
                ord => return ord,
            }
        }

        let al = ac.to_ascii_lowercase();
        let bl = bc.to_ascii_lowercase();
        match al.cmp(&bl) {
            Ordering::Equal => {
                ai += 1;
                bi += 1;
            }
            ord => return ord,
        }
    }

    match ab.len().cmp(&bb.len()) {
        Ordering::Equal => a.cmp(b),
        ord => ord,
    }
}

fn trim_leading_zeros(digits: &[u8]) -> &[u8] {
    let first_nonzero = digits
        .iter()
        .position(|&b| b != b'0')
        .unwrap_or(digits.len());
    if first_nonzero == digits.len() {
        b"0"
    } else {
        &digits[first_nonzero..]
    }
}

/// Directories-first, then natural name order — the File Explorer listing contract.
pub fn compare_dir_entries(a: &DirEntry, b: &DirEntry) -> Ordering {
    match (a.is_directory, b.is_directory) {
        (true, false) => Ordering::Less,
        (false, true) => Ordering::Greater,
        _ => compare_file_names(&a.name, &b.name),
    }
}

/// Lists a single authorized directory with directories-first natural sorting and optional pagination.
pub fn list_dir_sync(
    guard: &WorkspacePathGuard,
    path: &Path,
    options: &ListDirOptions,
) -> Result<ListDirResult, FsError> {
    let dir_path = guard.resolve(path, ResolveOptions::default())?;
    let read_dir = std::fs::read_dir(&dir_path)?;
    let mut entries = Vec::with_capacity(64);

    for item in read_dir {
        let entry = item?;
        let name = entry.file_name().to_string_lossy().into_owned();
        if !options.ignore_names.is_empty() && options.ignore_names.contains(&name) {
            continue;
        }
        let ft = entry.file_type()?;
        let is_symlink = ft.is_symlink();
        let mut is_directory = !is_symlink && ft.is_dir();
        if is_symlink && options.follow_symlinks {
            let child_path = dir_path.join(entry.file_name());
            if let Ok(resolved) = guard.resolve(&child_path, ResolveOptions::default())
                && let Ok(meta) = std::fs::metadata(resolved)
            {
                is_directory = meta.is_dir();
            }
        }
        entries.push(DirEntry {
            name,
            is_directory,
            is_symlink,
        });
    }

    entries.sort_unstable_by(compare_dir_entries);
    let total = entries.len();

    let sliced = if options.offset >= total {
        Vec::new()
    } else if let Some(limit) = options.max_entries {
        let end = options.offset.saturating_add(limit).min(total);
        entries[options.offset..end].to_vec()
    } else if options.offset > 0 {
        entries.split_off(options.offset)
    } else {
        entries
    };
    let truncated = options.offset.saturating_add(sliced.len()) < total;

    Ok(ListDirResult {
        entries: sliced,
        total,
        truncated,
    })
}

/// Async wrapper around `list_dir_sync` running on Tokio's blocking pool.
pub async fn list_dir(
    guard: WorkspacePathGuard,
    path: std::path::PathBuf,
    options: ListDirOptions,
) -> Result<ListDirResult, FsError> {
    tokio::task::spawn_blocking(move || list_dir_sync(&guard, &path, &options))
        .await
        .map_err(|e| FsError::Join(e.to_string()))?
}

/// Returns metadata for an authorized path.
pub fn stat_path_sync(guard: &WorkspacePathGuard, path: &Path) -> Result<FileStat, FsError> {
    let real_path = guard.resolve(path, ResolveOptions::default())?;
    let link_path = guard.resolve(
        path,
        ResolveOptions {
            preserve_symlink: true,
        },
    )?;
    let is_symlink = std::fs::symlink_metadata(&link_path)
        .map(|m| m.file_type().is_symlink())
        .unwrap_or(false);
    let meta = std::fs::metadata(&real_path)?;
    Ok(metadata_to_file_stat(&meta, is_symlink))
}

/// Async wrapper around `stat_path_sync`.
pub async fn stat_path(
    guard: WorkspacePathGuard,
    path: std::path::PathBuf,
) -> Result<FileStat, FsError> {
    tokio::task::spawn_blocking(move || stat_path_sync(&guard, &path))
        .await
        .map_err(|e| FsError::Join(e.to_string()))?
}

/// Checks existence for a batch of paths under `guard`; unauthorized paths report `false`.
pub fn paths_exist_sync(guard: &WorkspacePathGuard, paths: &[std::path::PathBuf]) -> Vec<bool> {
    paths
        .iter()
        .map(|p| {
            guard
                .resolve(p, ResolveOptions::default())
                .is_ok_and(|resolved| std::fs::metadata(resolved).is_ok())
        })
        .collect()
}

pub(crate) fn system_time_to_ms(time: Result<SystemTime, std::io::Error>) -> f64 {
    time.ok()
        .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
        .map(|d| d.as_secs_f64() * 1000.0)
        .unwrap_or(0.0)
}

fn metadata_to_file_stat(meta: &std::fs::Metadata, is_symlink: bool) -> FileStat {
    #[cfg(unix)]
    let mode = {
        use std::os::unix::fs::PermissionsExt;
        meta.permissions().mode() & 0o777
    };
    #[cfg(not(unix))]
    let mode = if meta.permissions().readonly() {
        0o444
    } else {
        0o666
    };

    #[cfg(unix)]
    let ctime_ms = {
        use std::os::unix::fs::MetadataExt;
        (meta.ctime() as f64) * 1000.0 + (meta.ctime_nsec() as f64) / 1_000_000.0
    };
    #[cfg(not(unix))]
    let ctime_ms = system_time_to_ms(meta.created());

    FileStat {
        size: meta.len(),
        entry_type: if meta.is_dir() {
            FileEntryType::Directory
        } else {
            FileEntryType::File
        },
        mtime: system_time_to_ms(meta.modified()),
        ctime_ms,
        mode,
        is_symlink,
    }
}
