//! Pasted local files -> `<workspace>/.orca/drops`, matching Electron's runtime drop import.

use std::path::{Path, PathBuf};

use crate::error::SshError;
use crate::sftp::{SftpClient, UploadFileOptions, WriteOptions, assert_inside_root};

const MAX_PATHS: usize = 256;
const MAX_PATH_BYTES: usize = 256 * 1024;
const MAX_FILE_BYTES: u64 = 2 * 1024 * 1024 * 1024;
const MAX_TOTAL_BYTES: u64 = 8 * 1024 * 1024 * 1024;
const EXCLUSIVE: UploadFileOptions = UploadFileOptions { exclusive: true };

#[derive(Debug, Default)]
pub struct DropReport {
    /// Remote paths of the sources that were uploaded completely.
    pub paths: Vec<String>,
    pub symlinks: usize,
    /// Missing, unreadable or special files.
    pub skipped: usize,
    pub failed: Vec<String>,
}

enum Rejected {
    Symlink,
    Skipped,
    Failed(String),
}

struct Source {
    /// (path below the source, is a directory); a single file is one empty relative path.
    entries: Vec<(PathBuf, bool)>,
    is_dir: bool,
    bytes: u64,
    /// Canonical source at scan time; nothing outside it is uploaded.
    real: PathBuf,
}

fn over_limit(path: &Path, size: u64, total: u64) -> Option<Rejected> {
    (size > MAX_FILE_BYTES || total > MAX_TOTAL_BYTES).then(|| {
        Rejected::Failed(format!(
            "'{}' is over the remote import limit (2 GB per file, 8 GB per paste)",
            path.file_name().unwrap_or_default().to_string_lossy()
        ))
    })
}

/// Lists a source without following links: one symlink anywhere rejects the whole source.
fn scan(root: &Path, total_before: u64) -> Result<Source, Rejected> {
    let meta = std::fs::symlink_metadata(root).map_err(|_| Rejected::Skipped)?;
    if meta.is_symlink() {
        return Err(Rejected::Symlink);
    }
    if !meta.is_file() && !meta.is_dir() {
        return Err(Rejected::Skipped);
    }
    let mut source = Source {
        entries: vec![(PathBuf::new(), meta.is_dir())],
        is_dir: meta.is_dir(),
        bytes: 0,
        real: std::fs::canonicalize(root).map_err(|_| Rejected::Skipped)?,
    };
    let fail = |error: std::io::Error| Rejected::Failed(error.to_string());
    let mut at = 0;
    while at < source.entries.len() {
        let (relative, is_dir) = source.entries[at].clone();
        at += 1;
        let path = if relative.as_os_str().is_empty() {
            root.to_path_buf()
        } else {
            root.join(&relative)
        };
        if is_dir {
            for entry in std::fs::read_dir(&path).map_err(fail)? {
                let entry = entry.map_err(fail)?;
                let kind = entry.file_type().map_err(fail)?;
                if kind.is_symlink() {
                    return Err(Rejected::Symlink);
                }
                if !kind.is_dir() && !kind.is_file() {
                    return Err(Rejected::Failed("Unsupported file type".into()));
                }
                source
                    .entries
                    .push((relative.join(entry.file_name()), kind.is_dir()));
            }
        } else {
            let size = std::fs::symlink_metadata(&path).map_err(fail)?.len();
            source.bytes += size;
            if let Some(rejected) = over_limit(&path, size, total_before + source.bytes) {
                return Err(rejected);
            }
        }
    }
    Ok(source)
}

/// Extensionless images get a suffix so agents recognise them.
fn remote_name(path: &Path, is_dir: bool) -> String {
    let name = path
        .file_name()
        .map_or_else(|| "attachment".into(), |n| n.to_string_lossy().into_owned());
    if is_dir || path.extension().is_some() {
        return name;
    }
    let mut head = [0u8; 12];
    let read = std::fs::File::open(path)
        .and_then(|mut file| std::io::Read::read(&mut file, &mut head))
        .unwrap_or(0);
    let head = &head[..read];
    let extension = if head.starts_with(b"\x89PNG") {
        "png"
    } else if head.starts_with(b"\xff\xd8\xff") {
        "jpg"
    } else if head.starts_with(b"GIF8") {
        "gif"
    } else if head.starts_with(b"RIFF") && head.get(8..12) == Some(b"WEBP") {
        "webp"
    } else {
        return name;
    };
    format!("{name}.{extension}")
}

/// Electron's sibling naming: name.ext, name copy.ext, name copy 2.ext.
fn copy_name(name: &str, copy: u32) -> String {
    if copy == 0 {
        return name.to_owned();
    }
    let dot = name.rfind('.').filter(|&at| at > 0).unwrap_or(name.len());
    let (stem, extension) = name.split_at(dot);
    let suffix = if copy == 1 {
        " copy".to_owned()
    } else {
        format!(" copy {copy}")
    };
    // Keep within the usual 255-byte file name limit.
    let mut end = stem
        .len()
        .min(255usize.saturating_sub(suffix.len() + extension.len()));
    while !stem.is_char_boundary(end) {
        end -= 1;
    }
    format!("{}{suffix}{extension}", &stem[..end])
}

impl SftpClient {
    async fn free_path(&self, dir: &str, name: &str) -> Result<String, SshError> {
        for copy in 0..10_000 {
            let path = format!("{dir}/{}", copy_name(name, copy));
            if self.symlink_metadata(&path).await.is_err() {
                return Ok(path);
            }
        }
        Err(SshError::Sftp(format!("no free name for {name}")))
    }

    /// `<root>/.orca/drops`, owner-only. A repo can ship either part as a symlink, so both are
    /// checked before anything is created or changed below them.
    async fn drops_dir(&self, root: &str) -> Result<String, SshError> {
        let mut dir = self.canonicalize(root).await?;
        for name in [".orca", "drops"] {
            dir = format!("{}/{name}", dir.trim_end_matches('/'));
            if self.symlink_metadata(&dir).await.is_err() {
                // Another paste may create it first; the check below decides.
                let _ = self.create_dir(&dir).await;
            }
            if !self.symlink_metadata(&dir).await?.is_dir() {
                return Err(SshError::Sftp(format!("{dir} is not a folder")));
            }
        }
        // The host refuses this for a folder we do not own, which then stays as it is.
        let _ = self.set_mode(&dir, 0o700).await;
        Ok(dir)
    }

    /// Never overwrites; a source that fails part way leaves nothing behind.
    async fn upload_source(
        &self,
        local: &Path,
        source: &Source,
        dest: &str,
    ) -> Result<(), SshError> {
        if !source.is_dir {
            assert_inside_root(&source.real, local).await?;
            return self.upload_file(local, dest, EXCLUSIVE).await;
        }
        // A failure here means the folder is not ours, so nothing is removed.
        self.create_dir(dest).await?;
        let result = async {
            for (relative, is_dir) in source.entries.iter().skip(1) {
                let below: Vec<_> = relative.iter().map(|p| p.to_string_lossy()).collect();
                let remote = format!("{dest}/{}", below.join("/"));
                if *is_dir {
                    self.create_dir(&remote).await?;
                } else {
                    let file = local.join(relative);
                    // A folder can be swapped for a symlink after the scan.
                    assert_inside_root(&source.real, &file).await?;
                    self.upload_file(&file, &remote, EXCLUSIVE).await?;
                }
            }
            Ok(())
        }
        .await;
        if result.is_err() {
            let _ = self.remove_dir_all(dest).await;
        }
        result
    }

    /// Uploads `sources` into `<root>/.orca/drops`. One source failing does not stop the others.
    pub async fn upload_drop(
        &self,
        root: &str,
        sources: &[PathBuf],
    ) -> Result<DropReport, SshError> {
        let path_bytes: usize = sources.iter().map(|p| p.as_os_str().len()).sum();
        if sources.len() > MAX_PATHS || path_bytes > MAX_PATH_BYTES {
            return Err(SshError::Sftp("Too many files in one paste".into()));
        }
        if !root.starts_with('/') {
            return Err(SshError::Sftp("Workspace path is not available".into()));
        }
        let dir = self.drops_dir(root).await?;
        // Keeps drops out of `git status`; an existing ignore file is left alone.
        let exclusive = WriteOptions {
            exclusive: true,
            ..WriteOptions::default()
        };
        let _ = self
            .write_file(&format!("{dir}/.gitignore"), b"*\n", exclusive)
            .await;
        let mut report = DropReport::default();
        let mut total = 0;
        for local in sources {
            let source = match scan(local, total) {
                Ok(source) => source,
                Err(Rejected::Symlink) => {
                    report.symlinks += 1;
                    continue;
                }
                Err(Rejected::Skipped) => {
                    report.skipped += 1;
                    continue;
                }
                Err(Rejected::Failed(reason)) => {
                    report.failed.push(reason);
                    continue;
                }
            };
            total += source.bytes;
            let uploaded = async {
                let name = remote_name(local, source.is_dir);
                let dest = self.free_path(&dir, &name).await?;
                self.upload_source(local, &source, &dest).await?;
                Ok::<_, SshError>(dest)
            }
            .await;
            match uploaded {
                Ok(dest) => report.paths.push(dest),
                Err(error) => report.failed.push(error.to_string()),
            }
        }
        Ok(report)
    }
}
