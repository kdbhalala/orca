//! Bounded file reading, chunk reads, and binary detection (T26).

use std::fs::{File, Metadata};
use std::io::{Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD as BASE64;
use serde::{Deserialize, Serialize};

use crate::ops::FsError;
use crate::ops::listing::system_time_to_ms;
use crate::ops::path_guard::{ResolveOptions, WorkspacePathGuard};

/// Bytes inspected for NUL bytes (matches git and Orca's `BINARY_PROBE_BYTES`).
pub const BINARY_PROBE_BYTES: usize = 8192;
/// Cap for mobile text reads (matches `MOBILE_FILE_READ_MAX_BYTES`).
pub const MOBILE_FILE_READ_MAX_BYTES: usize = 512 * 1024;
/// Default cap for desktop editor text reads (matches `MAX_TEXT_FILE_SIZE`).
pub const MAX_TEXT_FILE_SIZE: usize = 50 * 1024 * 1024;
/// Default cap for previewable binary payloads (matches `LOCAL_PREVIEWABLE_BINARY_MAX_BYTES`).
pub const LOCAL_PREVIEWABLE_BINARY_MAX_BYTES: usize = 10 * 1024 * 1024;
/// Upper bound for local previewable binaries (matches `MAX_PREVIEWABLE_BINARY_SIZE`).
pub const MAX_PREVIEWABLE_BINARY_SIZE: usize = 50 * 1024 * 1024;
/// Maximum byte length of a single chunk read (matches `assertFileReadRange`).
pub const MAX_READ_CHUNK_BYTES: usize = 512 * 1024;

const READ_CHUNK_BYTES: usize = 1024 * 1024;

/// Binary extensions matching `src/shared/file-preview/binary-file-extensions.ts` (SVG excluded).
pub const BINARY_FILE_EXTENSIONS: &[&str] = &[
    // Images (excluding .svg)
    ".png", ".jpg", ".jpeg", ".gif", ".webp", ".bmp", ".ico", // Archives
    ".7z", ".bz2", ".gz", ".jar", ".rar", ".tar", ".tgz", ".war", ".xz", ".zip", ".zst",
    // Audio and video
    ".aac", ".avi", ".flac", ".m4a", ".mkv", ".mov", ".mp3", ".mp4", ".ogg", ".wav", ".webm",
    // Documents
    ".doc", ".docx", ".pdf", ".ppt", ".pptx", ".xls", ".xlsx", // Fonts
    ".eot", ".otf", ".ttc", ".ttf", ".woff", ".woff2",
    // Compiled artifacts and datastores
    ".a", ".bin", ".class", ".dll", ".dylib", ".exe", ".idx", ".lockb", ".node", ".o", ".pack",
    ".pyc", ".pyd", ".so", ".sqlite", ".sqlite3", ".wasm",
];

/// Git's binary heuristic: true if any NUL byte appears in the first `BINARY_PROBE_BYTES`.
pub fn is_binary_buffer(bytes: &[u8]) -> bool {
    let probe_len = bytes.len().min(BINARY_PROBE_BYTES);
    bytes[..probe_len].contains(&0)
}

/// Extension-only binary guess (leading dot dotfiles like `.gitignore` have no extension).
pub fn has_binary_file_extension(file_path: &str) -> bool {
    let lower = file_path.to_ascii_lowercase();
    let sep = lower.rfind(['/', '\\']).map_or(0, |i| i + 1);
    let name = &lower[sep..];
    match name.rfind('.') {
        Some(dot) if dot > 0 => BINARY_FILE_EXTENSIONS.contains(&&name[dot..]),
        _ => false,
    }
}

// TODO(T02): move to orca-core
/// Text file read result with binary flag and truncation metadata.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ReadFileResult {
    pub content: String,
    pub is_binary: bool,
    pub truncated: bool,
    pub byte_length: u64,
}

// TODO(T02): move to orca-core
/// Chunked base64 file read result matching Orca's `RuntimeFileReadChunkResult`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FileReadChunkResult {
    pub content_base64: String,
    pub bytes_read: usize,
    pub eof: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub size: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub mtime: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub ctime: Option<f64>,
}

/// Opens a regular file without blocking on FIFOs (`O_NONBLOCK` on Unix) and checks `fstat`.
pub(crate) fn open_regular_file(path: &Path) -> Result<(File, Metadata), FsError> {
    let mut opts = std::fs::OpenOptions::new();
    opts.read(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        opts.custom_flags(libc::O_NONBLOCK);
    }
    let file = opts.open(path)?;
    let meta = file.metadata()?;
    if !meta.is_file() {
        return Err(FsError::NotARegularFile);
    }
    Ok((file, meta))
}

/// Reads up to `limit` bytes from `file`; returns `FileTooLarge` if the file exceeds `limit`.
pub(crate) fn read_file_bounded(
    file: &mut File,
    limit: usize,
    expected_size: u64,
) -> Result<Vec<u8>, FsError> {
    let mut out = Vec::with_capacity((expected_size as usize).min(limit).min(READ_CHUNK_BYTES));
    let cap = limit.saturating_add(1);
    let mut buf = vec![0u8; cap.clamp(1, READ_CHUNK_BYTES)];
    let mut total = 0usize;

    loop {
        let remaining = cap.saturating_sub(total);
        if remaining == 0 {
            return Err(FsError::FileTooLarge {
                actual: total as u64,
                limit: limit as u64,
            });
        }
        let to_read = remaining.min(buf.len());
        let n = file.read(&mut buf[..to_read])?;
        if n == 0 {
            return Ok(out);
        }
        total = total.saturating_add(n);
        if total > limit {
            return Err(FsError::FileTooLarge {
                actual: total as u64,
                limit: limit as u64,
            });
        }
        out.extend_from_slice(&buf[..n]);
    }
}

/// Reads up to `max_bytes` from the start of `file` without erroring on larger files.
pub(crate) fn read_file_prefix(file: &mut File, max_bytes: usize) -> Result<Vec<u8>, FsError> {
    let mut out = Vec::with_capacity(max_bytes.min(READ_CHUNK_BYTES));
    file.take(max_bytes as u64).read_to_end(&mut out)?;
    Ok(out)
}

/// Reads a text file under `guard` with a strict size cap and NUL-byte binary detection.
pub fn read_file_sync(
    guard: &WorkspacePathGuard,
    path: &Path,
    max_bytes: usize,
) -> Result<ReadFileResult, FsError> {
    let resolved = guard.resolve(path, ResolveOptions::default())?;
    let (mut file, meta) = open_regular_file(&resolved)?;
    let byte_length = meta.len();

    // Probe binaries before rejecting on text size cap so binary files report cleanly.
    if byte_length > BINARY_PROBE_BYTES as u64 {
        let probe = read_file_prefix(&mut file, BINARY_PROBE_BYTES)?;
        if is_binary_buffer(&probe) {
            return Ok(ReadFileResult {
                content: String::new(),
                is_binary: true,
                truncated: false,
                byte_length,
            });
        }
        file.seek(SeekFrom::Start(0))?;
    }

    if byte_length > max_bytes as u64 {
        return Err(FsError::FileTooLarge {
            actual: byte_length,
            limit: max_bytes as u64,
        });
    }

    let bytes = read_file_bounded(&mut file, max_bytes, byte_length)?;
    if is_binary_buffer(&bytes) {
        return Ok(ReadFileResult {
            content: String::new(),
            is_binary: true,
            truncated: false,
            byte_length: bytes.len() as u64,
        });
    }
    let content = String::from_utf8_lossy(&bytes).into_owned();
    Ok(ReadFileResult {
        content,
        is_binary: false,
        truncated: false,
        byte_length: bytes.len() as u64,
    })
}

/// Async wrapper around `read_file_sync`.
pub async fn read_file(
    guard: WorkspacePathGuard,
    path: PathBuf,
    max_bytes: usize,
) -> Result<ReadFileResult, FsError> {
    tokio::task::spawn_blocking(move || read_file_sync(&guard, &path, max_bytes))
        .await
        .map_err(|e| FsError::Join(e.to_string()))?
}

/// Validates and reads a single base64-encoded byte range from an authorized file.
pub fn read_file_chunk_sync(
    guard: &WorkspacePathGuard,
    path: &Path,
    offset: u64,
    length: usize,
) -> Result<FileReadChunkResult, FsError> {
    if length == 0 || length > MAX_READ_CHUNK_BYTES {
        return Err(FsError::InvalidRange { offset, length });
    }
    if offset > u64::MAX - (length as u64 - 1) {
        return Err(FsError::InvalidRange { offset, length });
    }
    let resolved = guard.resolve(path, ResolveOptions::default())?;
    let (mut file, meta) = open_regular_file(&resolved)?;
    let size = meta.len();

    let to_read = if offset >= size {
        0usize
    } else {
        ((size - offset).min(length as u64)) as usize
    };
    let mut buf = vec![0u8; to_read];
    let mut filled = 0usize;
    if to_read > 0 {
        file.seek(SeekFrom::Start(offset))?;
        while filled < to_read {
            let n = file.read(&mut buf[filled..to_read])?;
            if n == 0 {
                break;
            }
            filled += n;
        }
    }
    buf.truncate(filled);

    let eof = offset.saturating_add(filled as u64) >= size;
    #[cfg(unix)]
    let ctime = {
        use std::os::unix::fs::MetadataExt;
        Some((meta.ctime() as f64) * 1000.0 + (meta.ctime_nsec() as f64) / 1_000_000.0)
    };
    #[cfg(not(unix))]
    let ctime = Some(system_time_to_ms(meta.created()));

    Ok(FileReadChunkResult {
        content_base64: BASE64.encode(&buf),
        bytes_read: filled,
        eof,
        size: Some(size),
        mtime: Some(system_time_to_ms(meta.modified())),
        ctime,
    })
}

/// Async wrapper around `read_file_chunk_sync`.
pub async fn read_file_chunk(
    guard: WorkspacePathGuard,
    path: PathBuf,
    offset: u64,
    length: usize,
) -> Result<FileReadChunkResult, FsError> {
    tokio::task::spawn_blocking(move || read_file_chunk_sync(&guard, &path, offset, length))
        .await
        .map_err(|e| FsError::Join(e.to_string()))?
}
