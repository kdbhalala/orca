//! Atomic file writes, disk preconditions, create/rename/copy/delete, and move-to-trash (T26).

use std::fs::{File, OpenOptions};
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD as BASE64;
use serde::{Deserialize, Serialize};

use crate::ops::FsError;
use crate::ops::path_guard::{
    ResolveOptions, WorkspacePathGuard, assert_windows_usable_entry_name,
};

static TEMP_COUNTER: AtomicU64 = AtomicU64::new(1);

// TODO(T02): move to orca-core
/// Precondition matching `src/shared/file-write/file-write-disk-precondition.ts`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FileWriteDiskPrecondition {
    pub expected_signature: String,
    #[serde(default)]
    pub allow_missing: bool,
    #[serde(default)]
    pub require_lossless_utf8: bool,
    #[serde(default)]
    pub create_mode: Option<u32>,
}

// TODO(T02): move to orca-core
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum FileWriteDiskConflict {
    Changed,
    Missing,
    NotUtf8,
}

// TODO(T02): move to orca-core
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum FileWriteResult {
    Ok {
        ok: bool,
        #[serde(skip_serializing_if = "Option::is_none")]
        unchanged: Option<bool>,
    },
    Conflict {
        ok: bool,
        #[serde(rename = "diskConflict")]
        disk_conflict: FileWriteDiskConflict,
    },
}

impl FileWriteResult {
    pub fn ok() -> Self {
        Self::Ok {
            ok: true,
            unchanged: None,
        }
    }

    pub fn unchanged() -> Self {
        Self::Ok {
            ok: true,
            unchanged: Some(true),
        }
    }

    pub fn conflict(kind: FileWriteDiskConflict) -> Self {
        Self::Conflict {
            ok: false,
            disk_conflict: kind,
        }
    }
}

/// Exact two-lane FNV + UTF-16 length signature matching `disk-baseline-signature.ts`.
pub fn disk_baseline_signature(content: &str) -> String {
    let mut hash_a: u32 = 2_166_136_261;
    let mut hash_b: u32 = 84_696_351;
    let mut utf16_len: u64 = 0;
    for unit in content.encode_utf16() {
        let code = unit as u32;
        hash_a ^= code;
        hash_a = hash_a.wrapping_mul(16_777_619);
        hash_b = (hash_b ^ code).wrapping_mul(1_099_511_627);
        utf16_len += 1;
    }
    format!("{hash_a:x}-{hash_b:x}-{utf16_len:x}")
}

fn durable_temp_path(final_path: &Path) -> PathBuf {
    let pid = std::process::id();
    let ts = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    let seq = TEMP_COUNTER.fetch_add(1, Ordering::Relaxed);
    let mut name = final_path
        .file_name()
        .map(|n| n.to_os_string())
        .unwrap_or_default();
    name.push(format!(".{pid}.{ts}.{seq}.tmp"));
    final_path.with_file_name(name)
}

/// Best-effort directory fsync; unsupported on Windows and some filesystems.
fn sync_directory(dir: &Path) {
    #[cfg(unix)]
    if let Ok(file) = File::open(dir) {
        let _ = file.sync_all();
    }
    #[cfg(not(unix))]
    let _ = dir;
}

fn write_atomic_bytes(
    final_path: &Path,
    bytes: &[u8],
    create_mode: Option<u32>,
) -> Result<(), FsError> {
    if let Some(parent) = final_path.parent()
        && !parent.as_os_str().is_empty()
    {
        std::fs::create_dir_all(parent)?;
    }

    let tmp_path = durable_temp_path(final_path);
    let mut opts = OpenOptions::new();
    opts.write(true).create_new(true);
    #[cfg(unix)]
    if let Some(mode) = create_mode {
        use std::os::unix::fs::OpenOptionsExt;
        opts.mode(mode & 0o777);
    }
    #[cfg(not(unix))]
    let _ = create_mode;

    let write_res = (|| -> io::Result<()> {
        let mut file = opts.open(&tmp_path)?;
        file.write_all(bytes)?;
        file.sync_all()?;
        drop(file);
        rename_with_windows_retry(&tmp_path, final_path)?;
        Ok(())
    })();

    if let Err(err) = write_res {
        let _ = std::fs::remove_file(&tmp_path);
        return Err(FsError::Io(err));
    }

    if let Some(parent) = final_path.parent() {
        sync_directory(parent);
    }
    Ok(())
}

fn rename_with_windows_retry(from: &Path, to: &Path) -> io::Result<()> {
    #[cfg(target_os = "windows")]
    {
        let mut delay = std::time::Duration::from_millis(10);
        for attempt in 0..5 {
            match std::fs::rename(from, to) {
                Ok(()) => return Ok(()),
                Err(err) if attempt < 4 && matches!(err.raw_os_error(), Some(5) | Some(32)) => {
                    std::thread::sleep(delay);
                    delay *= 2;
                }
                Err(err) => return Err(err),
            }
        }
    }
    std::fs::rename(from, to)
}

/// Checks if a path is a directory via `symlink_metadata`.
fn ensure_not_directory(path: &Path) -> Result<(), FsError> {
    match std::fs::symlink_metadata(path) {
        Ok(meta) if meta.is_dir() => Err(FsError::IsADirectory),
        Ok(_) => Ok(()),
        Err(err) if err.kind() == io::ErrorKind::NotFound => Ok(()),
        Err(err) => Err(FsError::Io(err)),
    }
}

/// Atomically writes UTF-8 text to an authorized path (temp + fsync + rename + dir fsync).
pub fn write_file_sync(
    guard: &WorkspacePathGuard,
    path: &Path,
    content: &str,
) -> Result<(), FsError> {
    let resolved = guard.resolve(path, ResolveOptions::default())?;
    assert_windows_usable_entry_name(&resolved)?;
    ensure_not_directory(&resolved)?;
    write_atomic_bytes(&resolved, content.as_bytes(), None)
}

/// Writes UTF-8 text only if the current disk content matches `precondition`.
pub fn write_file_if_unchanged_sync(
    guard: &WorkspacePathGuard,
    path: &Path,
    content: &str,
    precondition: &FileWriteDiskPrecondition,
) -> Result<FileWriteResult, FsError> {
    let resolved = guard.resolve(path, ResolveOptions::default())?;
    assert_windows_usable_entry_name(&resolved)?;
    ensure_not_directory(&resolved)?;

    let existing_bytes = match File::open(&resolved) {
        Ok(mut f) => {
            let mut buf = Vec::new();
            f.read_to_end(&mut buf)?;
            Some(buf)
        }
        Err(err) if err.kind() == io::ErrorKind::NotFound => None,
        Err(err) => return Err(FsError::Io(err)),
    };

    match existing_bytes {
        None => {
            if !precondition.allow_missing {
                return Ok(FileWriteResult::conflict(FileWriteDiskConflict::Missing));
            }
            write_atomic_bytes(&resolved, content.as_bytes(), precondition.create_mode)?;
            Ok(FileWriteResult::ok())
        }
        Some(raw) => {
            let decoded_utf8 = std::str::from_utf8(&raw);
            let current = match decoded_utf8 {
                Ok(s) => s.to_owned(),
                Err(_) => {
                    if precondition.require_lossless_utf8 {
                        return Ok(FileWriteResult::conflict(FileWriteDiskConflict::NotUtf8));
                    }
                    String::from_utf8_lossy(&raw).into_owned()
                }
            };
            if current == content && decoded_utf8.is_ok() {
                return Ok(FileWriteResult::unchanged());
            }
            if disk_baseline_signature(&current) != precondition.expected_signature {
                return Ok(FileWriteResult::conflict(FileWriteDiskConflict::Changed));
            }
            if precondition.require_lossless_utf8 && decoded_utf8.is_err() {
                return Ok(FileWriteResult::conflict(FileWriteDiskConflict::NotUtf8));
            }
            // Preserve existing file mode on overwrite.
            let mode = {
                #[cfg(unix)]
                {
                    use std::os::unix::fs::PermissionsExt;
                    std::fs::metadata(&resolved)
                        .ok()
                        .map(|m| m.permissions().mode() & 0o777)
                }
                #[cfg(not(unix))]
                {
                    None
                }
            };
            write_atomic_bytes(&resolved, content.as_bytes(), mode)?;
            Ok(FileWriteResult::ok())
        }
    }
}

/// Writes or appends base64-decoded bytes to an authorized path.
pub fn write_file_base64_sync(
    guard: &WorkspacePathGuard,
    path: &Path,
    content_base64: &str,
    append: bool,
) -> Result<(), FsError> {
    let bytes = BASE64
        .decode(content_base64)
        .map_err(|e| FsError::InvalidInput(format!("invalid base64: {e}")))?;
    let resolved = guard.resolve(path, ResolveOptions::default())?;
    assert_windows_usable_entry_name(&resolved)?;
    if let Some(parent) = resolved.parent()
        && !parent.as_os_str().is_empty()
    {
        std::fs::create_dir_all(parent)?;
    }
    if append {
        let mut file = OpenOptions::new()
            .create(true)
            .append(true)
            .open(&resolved)?;
        file.write_all(&bytes)?;
        return Ok(());
    }
    let mut file = OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&resolved)?;
    if let Err(err) = file.write_all(&bytes) {
        drop(file);
        let _ = std::fs::remove_file(&resolved);
        return Err(FsError::Io(err));
    }
    Ok(())
}

/// Creates a new empty file without overwriting an existing entry.
pub fn create_file_sync(guard: &WorkspacePathGuard, path: &Path) -> Result<(), FsError> {
    let resolved = guard.resolve(path, ResolveOptions::default())?;
    assert_windows_usable_entry_name(&resolved)?;
    if let Some(parent) = resolved.parent()
        && !parent.as_os_str().is_empty()
    {
        std::fs::create_dir_all(parent)?;
    }
    OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&resolved)?;
    Ok(())
}

/// Creates a directory (and any missing parents) under `guard`.
pub fn create_dir_sync(guard: &WorkspacePathGuard, path: &Path) -> Result<(), FsError> {
    let resolved = guard.resolve(path, ResolveOptions::default())?;
    assert_windows_usable_entry_name(&resolved)?;
    std::fs::create_dir_all(&resolved)?;
    Ok(())
}

/// Creates a single directory without clobbering an existing entry.
pub fn create_dir_no_clobber_sync(guard: &WorkspacePathGuard, path: &Path) -> Result<(), FsError> {
    let resolved = guard.resolve(path, ResolveOptions::default())?;
    assert_windows_usable_entry_name(&resolved)?;
    std::fs::create_dir(&resolved)?;
    Ok(())
}

/// Renames `from` to `to` without replacing an existing destination, preserving symlinks.
pub fn rename_no_clobber_sync(
    guard: &WorkspacePathGuard,
    from: &Path,
    to: &Path,
) -> Result<(), FsError> {
    let opts = ResolveOptions {
        preserve_symlink: true,
    };
    let old_path = guard.resolve(from, opts)?;
    let new_path = guard.resolve(to, opts)?;
    assert_windows_usable_entry_name(&new_path)?;
    if std::fs::symlink_metadata(&new_path).is_ok() {
        return Err(FsError::AlreadyExists(new_path.display().to_string()));
    }
    if let Some(parent) = new_path.parent()
        && !parent.as_os_str().is_empty()
    {
        std::fs::create_dir_all(parent)?;
    }
    // Use hard_link + unlink on Unix for atomic no-clobber when both are on the same volume and not dirs.
    #[cfg(unix)]
    if let Ok(meta) = std::fs::symlink_metadata(&old_path)
        && !meta.is_dir()
    {
        match std::fs::hard_link(&old_path, &new_path) {
            Ok(()) => {
                std::fs::remove_file(&old_path)?;
                return Ok(());
            }
            Err(err) if err.kind() == io::ErrorKind::AlreadyExists => {
                return Err(FsError::AlreadyExists(new_path.display().to_string()));
            }
            Err(_) => {}
        }
    }
    rename_with_windows_retry(&old_path, &new_path)?;
    Ok(())
}

/// Copies a regular file from an authorized source to an authorized destination without clobbering.
pub fn copy_file_sync(
    guard: &WorkspacePathGuard,
    source: &Path,
    destination: &Path,
) -> Result<(), FsError> {
    let src = guard.resolve(source, ResolveOptions::default())?;
    let dst = guard.resolve(
        destination,
        ResolveOptions {
            preserve_symlink: true,
        },
    )?;
    assert_windows_usable_entry_name(&dst)?;
    if let Some(parent) = dst.parent()
        && !parent.as_os_str().is_empty()
    {
        std::fs::create_dir_all(parent)?;
    }
    let mut reader = File::open(&src)?;
    let mut writer = OpenOptions::new().write(true).create_new(true).open(&dst)?;
    if let Err(err) = io::copy(&mut reader, &mut writer) {
        drop(writer);
        let _ = std::fs::remove_file(&dst);
        return Err(FsError::Io(err));
    }
    Ok(())
}

/// Permanently deletes a file, symlink, or directory under `guard` (never follows leaf symlinks).
pub fn delete_path_sync(
    guard: &WorkspacePathGuard,
    path: &Path,
    recursive: bool,
) -> Result<(), FsError> {
    let target = guard.resolve(
        path,
        ResolveOptions {
            preserve_symlink: true,
        },
    )?;
    let meta = match std::fs::symlink_metadata(&target) {
        Ok(m) => m,
        Err(err) if err.kind() == io::ErrorKind::NotFound => return Ok(()),
        Err(err) => return Err(FsError::Io(err)),
    };
    if meta.is_dir() && !meta.file_type().is_symlink() {
        if recursive {
            std::fs::remove_dir_all(&target)?;
        } else {
            std::fs::remove_dir(&target)?;
        }
    } else {
        std::fs::remove_file(&target)?;
    }
    Ok(())
}

/// Moves a file, symlink, or directory under `guard` to the OS Trash / Recycle Bin.
pub fn move_to_trash_sync(guard: &WorkspacePathGuard, path: &Path) -> Result<(), FsError> {
    let target = guard.resolve(
        path,
        ResolveOptions {
            preserve_symlink: true,
        },
    )?;
    if std::fs::symlink_metadata(&target).is_err() {
        return Err(FsError::Io(io::Error::new(
            io::ErrorKind::NotFound,
            format!("path not found: {}", target.display()),
        )));
    }
    trash::delete(&target).map_err(|e| FsError::Trash(e.to_string()))
}

pub async fn write_file(
    guard: WorkspacePathGuard,
    path: PathBuf,
    content: String,
) -> Result<(), FsError> {
    tokio::task::spawn_blocking(move || write_file_sync(&guard, &path, &content))
        .await
        .map_err(|e| FsError::Join(e.to_string()))?
}

pub async fn delete_path(
    guard: WorkspacePathGuard,
    path: PathBuf,
    recursive: bool,
) -> Result<(), FsError> {
    tokio::task::spawn_blocking(move || delete_path_sync(&guard, &path, recursive))
        .await
        .map_err(|e| FsError::Join(e.to_string()))?
}

pub async fn move_to_trash(guard: WorkspacePathGuard, path: PathBuf) -> Result<(), FsError> {
    tokio::task::spawn_blocking(move || move_to_trash_sync(&guard, &path))
        .await
        .map_err(|e| FsError::Join(e.to_string()))?
}
