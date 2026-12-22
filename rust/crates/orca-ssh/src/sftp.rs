//! SFTP client operations matching Orca's `src/main/ssh/file-transfer`.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use russh_sftp::client::SftpSession;
use russh_sftp::protocol::{FileAttributes, OpenFlags};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::sync::Semaphore;

use crate::error::SshError;

/// Matches Orca's directory upload concurrency cap (`active.size >= 4` in `sftp-upload.ts`).
const MAX_PARALLEL_DIR_UPLOADS: usize = 4;

const MAX_WORKSPACE_FILE_BYTES: u64 = 10_000_000;
const MAX_PASTE_FILE_BYTES: usize = 50 * 1024 * 1024;

#[derive(Debug, Clone)]
pub struct RemoteDirEntry {
    pub name: String,
    pub is_dir: bool,
    pub is_symlink: bool,
    pub size: u64,
    pub permissions: Option<u32>,
}

#[derive(Debug, Clone, Copy, Default)]
pub struct WriteOptions {
    pub append: bool,
    pub exclusive: bool,
}

#[derive(Debug, Clone, Copy, Default)]
pub struct UploadFileOptions {
    pub exclusive: bool,
}

pub struct SftpClient {
    session: Arc<SftpSession>,
}

impl SftpClient {
    pub(crate) fn new(session: SftpSession) -> Self {
        Self {
            session: Arc::new(session),
        }
    }

    pub async fn canonicalize(&self, path: &str) -> Result<String, SshError> {
        self.session
            .canonicalize(path)
            .await
            .map_err(|e| SshError::Sftp(format!("canonicalize {path}: {e}")))
    }

    pub async fn metadata(&self, path: &str) -> Result<FileAttributes, SshError> {
        self.session
            .metadata(path)
            .await
            .map_err(|e| SshError::Sftp(format!("metadata {path}: {e}")))
    }

    pub async fn symlink_metadata(&self, path: &str) -> Result<FileAttributes, SshError> {
        self.session
            .symlink_metadata(path)
            .await
            .map_err(|e| SshError::Sftp(format!("symlink_metadata {path}: {e}")))
    }

    pub async fn read_dir(&self, path: &str) -> Result<Vec<RemoteDirEntry>, SshError> {
        let entries = self
            .session
            .read_dir(path)
            .await
            .map_err(|e| SshError::Sftp(format!("read_dir {path}: {e}")))?;
        let mut out = Vec::new();
        for entry in entries {
            let name = entry.file_name();
            if name == "." || name == ".." {
                continue;
            }
            let meta = entry.metadata();
            out.push(RemoteDirEntry {
                name,
                is_dir: meta.is_dir(),
                is_symlink: meta.is_symlink(),
                size: meta.size.unwrap_or(0),
                permissions: meta.permissions,
            });
        }
        out.sort_by(|a, b| a.name.cmp(&b.name));
        Ok(out)
    }

    pub async fn create_dir(&self, path: &str) -> Result<(), SshError> {
        self.session
            .create_dir(path)
            .await
            .map_err(|e| SshError::Sftp(format!("create_dir {path}: {e}")))
    }

    pub async fn create_dir_all(&self, path: &str) -> Result<(), SshError> {
        let normalized = path.replace('\\', "/");
        let is_abs = normalized.starts_with('/');
        let mut current = if is_abs {
            String::from("/")
        } else {
            String::new()
        };
        for seg in normalized.split('/').filter(|s| !s.is_empty()) {
            if !current.is_empty() && !current.ends_with('/') {
                current.push('/');
            }
            current.push_str(seg);
            if self.metadata(&current).await.is_ok() {
                continue;
            }
            if let Err(err) = self.create_dir(&current).await {
                // Allow races where the directory appeared between stat and mkdir.
                match self.metadata(&current).await {
                    Ok(meta) if meta.is_dir() => {}
                    _ => return Err(err),
                }
            }
        }
        Ok(())
    }

    pub async fn remove_file(&self, path: &str) -> Result<(), SshError> {
        self.session
            .remove_file(path)
            .await
            .map_err(|e| SshError::Sftp(format!("remove_file {path}: {e}")))
    }

    pub async fn remove_dir(&self, path: &str) -> Result<(), SshError> {
        self.session
            .remove_dir(path)
            .await
            .map_err(|e| SshError::Sftp(format!("remove_dir {path}: {e}")))
    }

    pub async fn remove_dir_all(&self, remote_dir: &str) -> Result<(), SshError> {
        let base = remote_dir.trim_end_matches('/');
        let mut stack: Vec<(String, bool)> = vec![(base.to_string(), false)];
        while let Some((dir, ready_to_remove)) = stack.pop() {
            if ready_to_remove {
                self.remove_dir(&dir).await?;
                continue;
            }
            let entries = self.read_dir(&dir).await?;
            stack.push((dir.clone(), true));
            for entry in entries {
                let child = format!("{dir}/{}", entry.name);
                if entry.is_dir && !entry.is_symlink {
                    stack.push((child, false));
                } else {
                    self.remove_file(&child).await?;
                }
            }
        }
        Ok(())
    }

    pub async fn rename(&self, old_path: &str, new_path: &str) -> Result<(), SshError> {
        self.session
            .rename(old_path, new_path)
            .await
            .map_err(|e| SshError::Sftp(format!("rename {old_path} -> {new_path}: {e}")))
    }

    pub async fn read_file(&self, remote_path: &str) -> Result<Vec<u8>, SshError> {
        let mut file = self
            .session
            .open(remote_path)
            .await
            .map_err(|e| SshError::Sftp(format!("open {remote_path}: {e}")))?;
        let mut buf = Vec::new();
        file.read_to_end(&mut buf)
            .await
            .map_err(|e| SshError::Sftp(format!("read {remote_path}: {e}")))?;
        Ok(buf)
    }

    pub async fn write_file(
        &self,
        remote_path: &str,
        contents: &[u8],
        options: WriteOptions,
    ) -> Result<(), SshError> {
        let flags = if options.append {
            OpenFlags::CREATE | OpenFlags::WRITE | OpenFlags::APPEND
        } else if options.exclusive {
            OpenFlags::CREATE | OpenFlags::WRITE | OpenFlags::EXCLUDE
        } else {
            OpenFlags::CREATE | OpenFlags::WRITE | OpenFlags::TRUNCATE
        };
        let mut file = self
            .session
            .open_with_flags(remote_path, flags)
            .await
            .map_err(|e| SshError::Sftp(format!("open {remote_path}: {e}")))?;
        file.write_all(contents)
            .await
            .map_err(|e| SshError::Sftp(format!("write {remote_path}: {e}")))?;
        file.shutdown()
            .await
            .map_err(|e| SshError::Sftp(format!("close {remote_path}: {e}")))?;
        Ok(())
    }

    pub async fn write_string(&self, remote_path: &str, contents: &str) -> Result<(), SshError> {
        self.write_file(remote_path, contents.as_bytes(), WriteOptions::default())
            .await
    }

    /// Uploads a regular local file (refuses symlinks and non-regular files, matching `sftp-file-upload.ts`).
    pub async fn upload_file(
        &self,
        local_path: &Path,
        remote_path: &str,
        options: UploadFileOptions,
    ) -> Result<(), SshError> {
        upload_file_inner(self.session.clone(), local_path, remote_path, options).await
    }

    pub async fn download_file(
        &self,
        remote_path: &str,
        local_path: &Path,
    ) -> Result<(), SshError> {
        let mut remote = self
            .session
            .open(remote_path)
            .await
            .map_err(|e| SshError::Sftp(format!("open {remote_path}: {e}")))?;
        let mut local = tokio::fs::File::create(local_path).await?;
        tokio::io::copy(&mut remote, &mut local)
            .await
            .map_err(|e| SshError::Sftp(format!("download {remote_path}: {e}")))?;
        local.flush().await?;
        Ok(())
    }

    /// Recursively uploads a local directory with root containment checks and bounded concurrency.
    pub async fn upload_directory(
        &self,
        local_dir: &Path,
        remote_dir: &str,
        options: UploadFileOptions,
    ) -> Result<(), SshError> {
        let root_real = tokio::fs::canonicalize(local_dir).await?;
        let sem = Arc::new(Semaphore::new(MAX_PARALLEL_DIR_UPLOADS));
        let mut tasks = Vec::new();
        let mut dirs: Vec<(PathBuf, String)> = vec![(
            local_dir.to_path_buf(),
            remote_dir.trim_end_matches('/').to_string(),
        )];

        while let Some((cur_local, cur_remote)) = dirs.pop() {
            assert_inside_root(&root_real, &cur_local).await?;
            match self.create_dir(&cur_remote).await {
                Ok(()) => {}
                Err(e) if !options.exclusive => {
                    if !self.metadata(&cur_remote).await.is_ok_and(|m| m.is_dir()) {
                        return Err(e);
                    }
                }
                Err(e) => return Err(e),
            }
            let mut rd = tokio::fs::read_dir(&cur_local).await?;
            while let Some(entry) = rd.next_entry().await? {
                let name = entry.file_name();
                let name_str = name.to_string_lossy();
                let child_local = entry.path();
                let child_remote = format!("{cur_remote}/{name_str}");
                assert_inside_root(&root_real, &child_local).await?;
                let meta = tokio::fs::symlink_metadata(&child_local).await?;
                if meta.file_type().is_symlink() {
                    continue;
                }
                if meta.is_dir() {
                    dirs.push((child_local, child_remote));
                } else if meta.is_file() {
                    let permit = sem
                        .clone()
                        .acquire_owned()
                        .await
                        .map_err(|_| SshError::Aborted)?;
                    let session = self.session.clone();
                    tasks.push(tokio::spawn(async move {
                        let _permit = permit;
                        upload_file_inner(session, &child_local, &child_remote, options).await
                    }));
                }
            }
        }

        for task in tasks {
            task.await
                .map_err(|e| SshError::Sftp(format!("upload task panicked: {e}")))??;
        }
        Ok(())
    }

    pub async fn close(self) -> Result<(), SshError> {
        self.session
            .close()
            .await
            .map_err(|e| SshError::Sftp(format!("sftp close: {e}")))
    }
}

async fn upload_file_inner(
    session: Arc<SftpSession>,
    local_path: &Path,
    remote_path: &str,
    options: UploadFileOptions,
) -> Result<(), SshError> {
    let pre_stat = tokio::fs::symlink_metadata(local_path).await?;
    if pre_stat.file_type().is_symlink() || !pre_stat.is_file() {
        return Err(SshError::Sftp(format!(
            "unsupported upload source: {}",
            local_path.display()
        )));
    }
    let mut local = open_regular_nofollow(local_path).await?;
    let opened_stat = local.metadata().await?;
    if !opened_stat.is_file() || opened_stat.len() != pre_stat.len() {
        return Err(SshError::Sftp(format!(
            "file changed during upload: {}",
            local_path.display()
        )));
    }

    let flags = if options.exclusive {
        OpenFlags::CREATE | OpenFlags::WRITE | OpenFlags::EXCLUDE
    } else {
        OpenFlags::CREATE | OpenFlags::WRITE | OpenFlags::TRUNCATE
    };
    let mut remote = session
        .open_with_flags(remote_path, flags)
        .await
        .map_err(|e| SshError::Sftp(format!("open {remote_path}: {e}")))?;

    let written = async {
        let mut buf = vec![0u8; 32 * 1024];
        loop {
            let n = local.read(&mut buf).await?;
            if n == 0 {
                break;
            }
            remote
                .write_all(&buf[..n])
                .await
                .map_err(|e| SshError::Sftp(format!("write {remote_path}: {e}")))?;
        }
        remote
            .shutdown()
            .await
            .map_err(|e| SshError::Sftp(format!("close {remote_path}: {e}")))
    }
    .await;
    // An exclusive create made this file, so a partial one is ours to remove.
    if written.is_err() && options.exclusive {
        let _ = session.remove_file(remote_path).await;
    }
    written
}

async fn open_regular_nofollow(path: &Path) -> Result<tokio::fs::File, std::io::Error> {
    #[cfg(unix)]
    {
        let std_file = std::fs::OpenOptions::new()
            .read(true)
            .custom_flags(libc::O_NOFOLLOW)
            .open(path)?;
        Ok(tokio::fs::File::from_std(std_file))
    }
    #[cfg(not(unix))]
    {
        tokio::fs::File::open(path).await
    }
}

#[cfg(unix)]
use std::os::unix::fs::OpenOptionsExt;

pub(crate) async fn assert_inside_root(root_real: &Path, candidate: &Path) -> Result<(), SshError> {
    let cand_real = tokio::fs::canonicalize(candidate).await?;
    let mut root_comps = root_real.components();
    let mut cand_comps = cand_real.components();
    loop {
        match (root_comps.next(), cand_comps.next()) {
            (None, _) => return Ok(()),
            (Some(a), Some(b)) if a == b => continue,
            _ => {
                return Err(SshError::Sftp(format!(
                    "path escaped upload root: {}",
                    candidate.display()
                )));
            }
        }
    }
}

impl SftpClient {
    pub async fn workspace_file(&self, root: &str, path: &str) -> Result<String, SshError> {
        let root = self.canonicalize(root).await?;
        let dest = self.canonicalize(path).await?;
        if !contained(&root, &dest) {
            return Err(SshError::Sftp("File outside workspace".into()));
        }
        Ok(dest)
    }

    /// Reads the canonical file inside `root`, refusing files over 10 MB before opening them.
    pub async fn read_workspace_file(&self, root: &str, path: &str) -> Result<Vec<u8>, SshError> {
        let dest = self.workspace_file(root, path).await?;
        self.read_capped(&dest).await
    }

    async fn read_capped(&self, dest: &str) -> Result<Vec<u8>, SshError> {
        let refused = || SshError::Sftp("Expected a regular workspace file under 10 MB".into());
        let meta = self.metadata(dest).await?;
        if !meta.is_regular() || meta.size.is_none_or(|n| n > MAX_WORKSPACE_FILE_BYTES) {
            return Err(refused());
        }
        let file = self
            .session
            .open(dest)
            .await
            .map_err(|e| SshError::Sftp(format!("open {dest}: {e}")))?;
        let mut buf = Vec::new();
        // The file can grow after the size check.
        file.take(MAX_WORKSPACE_FILE_BYTES + 1)
            .read_to_end(&mut buf)
            .await
            .map_err(|e| SshError::Sftp(format!("read {dest}: {e}")))?;
        if buf.len() as u64 > MAX_WORKSPACE_FILE_BYTES {
            return Err(refused());
        }
        Ok(buf)
    }

    pub(crate) async fn set_mode(&self, path: &str, mode: u32) -> Result<(), SshError> {
        let mut attrs = FileAttributes::empty();
        attrs.permissions = Some(mode);
        self.session
            .set_metadata(path, attrs)
            .await
            .map_err(|e| SshError::Sftp(format!("chmod {path}: {e}")))
    }

    async fn create_private(&self, path: &str) -> Result<russh_sftp::client::fs::File, SshError> {
        let mut attrs = FileAttributes::empty();
        attrs.permissions = Some(0o600);
        self.session
            .open_with_flags_and_attributes(
                path,
                OpenFlags::CREATE | OpenFlags::WRITE | OpenFlags::EXCLUDE,
                attrs,
            )
            .await
            .map_err(|e| SshError::Sftp(format!("create {path}: {e}")))
    }

    /// Saves a pasted file as a new owner-only file in the host's `/tmp`, returning its path.
    pub async fn write_temp_file(&self, name: &str, data: &[u8]) -> Result<String, SshError> {
        if name.contains('/') || data.len() > MAX_PASTE_FILE_BYTES {
            return Err(SshError::Sftp("Refused pasted file".into()));
        }
        let path = format!("/tmp/{name}");
        let mut file = self.create_private(&path).await?;
        let written = async {
            file.write_all(data).await?;
            file.shutdown().await
        }
        .await;
        if let Err(error) = written {
            let _ = self.remove_file(&path).await;
            return Err(SshError::Sftp(format!("write {path}: {error}")));
        }
        Ok(path)
    }

    pub async fn replace_if_unchanged(
        &self,
        path: &str,
        root: &str,
        expected: &[u8],
        data: &[u8],
    ) -> Result<bool, SshError> {
        let dest = self.workspace_file(root, path).await?;
        if self.read_capped(&dest).await? != expected {
            return Ok(false);
        }
        let mode = self
            .metadata(&dest)
            .await?
            .permissions
            .ok_or_else(|| SshError::Sftp("Missing permissions".into()))?;
        let tmp = format!("{dest}.orca-{:032x}", rand::random::<u128>());
        let err = |e: russh_sftp::client::error::Error| SshError::Sftp(e.to_string());
        let mut file = self.create_private(&tmp).await?;
        let result = async {
            file.write_all(data)
                .await
                .map_err(|e| SshError::Sftp(e.to_string()))?;
            file.shutdown()
                .await
                .map_err(|e| SshError::Sftp(e.to_string()))?;
            let mut attrs = FileAttributes::empty();
            attrs.permissions = Some(mode & 0o7777);
            self.session
                .set_metadata(tmp.as_str(), attrs)
                .await
                .map_err(err)?;
            if self.read_capped(&dest).await? != expected
                || self.workspace_file(root, path).await? != dest
                || self.canonicalize(&dest).await? != dest
            {
                return Ok(false);
            }
            if !self
                .session
                .posix_rename(tmp.as_str(), dest.as_str())
                .await
                .map_err(err)?
            {
                return Err(SshError::Sftp("Server lacks atomic rename".into()));
            }
            Ok(true)
        }
        .await;
        if !matches!(result, Ok(true)) {
            let _ = self.remove_file(&tmp).await;
        }
        result
    }
}

fn contained(root: &str, dest: &str) -> bool {
    root.starts_with('/')
        && dest
            .strip_prefix(root.trim_end_matches('/'))
            .is_some_and(|tail| tail.starts_with('/'))
}
#[cfg(all(test, unix))]
#[test]
fn resolved_workspace_boundary() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("work");
    let sibling = dir.path().join("work2");
    for p in [&root, &sibling] {
        std::fs::create_dir(p).unwrap();
        std::fs::write(p.join("doc"), "original").unwrap();
    }
    for (name, target, allowed) in [("inside", &root, true), ("outside", &sibling, false)] {
        std::os::unix::fs::symlink(target, root.join(name)).unwrap();
        let dest = root.join(name).join("doc").canonicalize().unwrap();
        assert_eq!(
            contained(
                root.canonicalize().unwrap().to_str().unwrap(),
                dest.to_str().unwrap()
            ),
            allowed
        );
    }
}
