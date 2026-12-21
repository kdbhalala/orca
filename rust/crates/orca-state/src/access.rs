//! Cross-process directory-based access protocol matching
//! `src/main/persistence/profile-state/access/profile-state-access*.ts`.
//!
//! Coordinates desktop Electron Orca, `orcad`, CLI offline readers, and Rust processes via
//! `<userData>/.profile-state-access/{participants,candidates,maintenance}`.

use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::atomic::{best_effort_sync_dir, prepare_directory, rename_with_windows_retry};
use crate::error::{Error, Result};
use crate::paths::{is_valid_profile_id, profile_data_file, profile_state_db_file};

#[derive(Debug, Clone)]
pub struct AccessPaths {
    pub root: PathBuf,
    pub participants: PathBuf,
    pub candidates: PathBuf,
    pub maintenance: PathBuf,
}

impl AccessPaths {
    pub fn ensure(user_data_path: &Path) -> Result<Self> {
        prepare_directory(user_data_path, Some(0o700))?;
        let real = std::fs::canonicalize(user_data_path)?;
        let root = real.join(".profile-state-access");
        let paths = Self {
            participants: root.join("participants"),
            candidates: root.join("candidates"),
            maintenance: root.join("maintenance"),
            root,
        };
        for dir in [&paths.root, &paths.participants, &paths.candidates] {
            prepare_directory(dir, Some(0o700))?;
        }
        Ok(paths)
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AccessOwner {
    pub token: String,
    pub pid: u32,
    pub host: String,
    pub platform: String,
    pub pid_namespace: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub boot_identity: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub machine_identity: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub process_start_identity: Option<String>,
}

fn is_valid_token(token: &str) -> bool {
    token.len() == 36
        && token
            .bytes()
            .all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f' | b'-'))
}

fn current_platform() -> &'static str {
    if cfg!(target_os = "macos") {
        "darwin"
    } else if cfg!(target_os = "windows") {
        "win32"
    } else if cfg!(target_os = "linux") {
        "linux"
    } else {
        std::env::consts::OS
    }
}

fn current_hostname() -> String {
    #[cfg(unix)]
    {
        let mut buf = [0u8; 256];
        // SAFETY: valid writable buffer with capacity `buf.len()`.
        let rc = unsafe { libc::gethostname(buf.as_mut_ptr().cast(), buf.len()) };
        if rc == 0 {
            let end = buf.iter().position(|&b| b == 0).unwrap_or(buf.len());
            if let Ok(s) = std::str::from_utf8(&buf[..end])
                && !s.is_empty()
            {
                return s.to_owned();
            }
        }
    }
    #[cfg(windows)]
    {
        if let Ok(name) = std::env::var("COMPUTERNAME")
            && !name.is_empty()
        {
            return name;
        }
    }
    "unknown-host".to_owned()
}

fn current_pid_namespace() -> Option<String> {
    #[cfg(target_os = "linux")]
    {
        std::fs::read_link("/proc/self/ns/pid")
            .ok()
            .map(|p| p.to_string_lossy().into_owned())
    }
    #[cfg(not(target_os = "linux"))]
    {
        None
    }
}

fn owner_exited(owner: &AccessOwner) -> bool {
    if owner.platform != current_platform() || owner.host != current_hostname() {
        return false;
    }
    #[cfg(target_os = "linux")]
    {
        let ns = current_pid_namespace();
        if owner.pid_namespace.is_none() || owner.pid_namespace != ns {
            return false;
        }
    }
    #[cfg(unix)]
    {
        let Ok(pid) = i32::try_from(owner.pid) else {
            return false;
        };
        if pid <= 0 {
            return false;
        }
        // SAFETY: signal 0 performs only existence/permission check without delivering a signal.
        let rc = unsafe { libc::kill(pid, 0) };
        if rc == 0 {
            return false;
        }
        std::io::Error::last_os_error().raw_os_error() == Some(libc::ESRCH)
    }
    #[cfg(not(unix))]
    {
        // Conservative on Windows without process-creation identity checks: never reclaim blindly.
        let _ = owner;
        false
    }
}

fn read_owner_file(path: &Path) -> Result<Option<AccessOwner>> {
    let meta = match std::fs::symlink_metadata(path) {
        Ok(m) => m,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(err) => {
            return Err(Error::Access(format!(
                "owner metadata unreadable at {}: {err}",
                path.display()
            )));
        }
    };
    if !meta.file_type().is_file() {
        return Err(Error::Access(format!(
            "profile state owner is not a regular file: {}",
            path.display()
        )));
    }
    let text = match std::fs::read_to_string(path) {
        Ok(t) => t,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(err) => {
            return Err(Error::Access(format!(
                "owner file unreadable at {}: {err}",
                path.display()
            )));
        }
    };
    let owner: AccessOwner = serde_json::from_str(&text)
        .map_err(|_| Error::Access(format!("malformed owner record: {}", path.display())))?;
    if !is_valid_token(&owner.token) || owner.pid == 0 || owner.host.is_empty() {
        return Err(Error::Access(format!(
            "invalid owner record fields: {}",
            path.display()
        )));
    }
    Ok(Some(owner))
}

fn remove_file_ignoring_missing(path: &Path) -> Result<()> {
    match std::fs::remove_file(path) {
        Ok(()) => Ok(()),
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(err) => Err(Error::Io(err)),
    }
}

fn remove_empty_dir_ignoring_busy(path: &Path) {
    let _ = std::fs::remove_dir(path);
}

/// Reclaims an owner directory only when positive owner-exit proof exists.
pub fn reclaim_exited_owner(path: &Path) -> Result<()> {
    let meta = match std::fs::symlink_metadata(path) {
        Ok(m) => m,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Ok(()),
        Err(err) => return Err(Error::Io(err)),
    };
    if !meta.file_type().is_dir() {
        return Err(Error::Access(format!(
            "profile state owner is not a directory: {}",
            path.display()
        )));
    }
    let entries = match std::fs::read_dir(path) {
        Ok(e) => e,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Ok(()),
        Err(err) => return Err(Error::Io(err)),
    };
    for entry in entries {
        let entry = entry?;
        let name = entry.file_name().to_string_lossy().into_owned();
        let Some(token) = name.strip_suffix(".owner") else {
            return Err(Error::Access(format!(
                "profile state ownership is unverifiable: {}",
                path.display()
            )));
        };
        if !is_valid_token(token) {
            return Err(Error::Access(format!(
                "profile state ownership token invalid: {}",
                path.display()
            )));
        }
        let owner_path = entry.path();
        let Some(owner) = read_owner_file(&owner_path)? else {
            continue;
        };
        if owner.token != token || !owner_exited(&owner) {
            return Err(Error::Access(format!(
                "profile state is in use by PID {} on {} ({})",
                owner.pid,
                owner.host,
                path.display()
            )));
        }
        remove_file_ignoring_missing(&owner_path)?;
    }
    remove_empty_dir_ignoring_busy(path);
    Ok(())
}

/// Returns `true` if a live exclusive maintenance lock is currently held for `user_data_path`.
pub fn is_maintenance_locked(user_data_path: &Path) -> bool {
    let maint = user_data_path
        .join(".profile-state-access")
        .join("maintenance");
    if !maint.exists() {
        return false;
    }
    let Ok(entries) = std::fs::read_dir(&maint) else {
        return true;
    };
    for entry in entries.flatten() {
        if let Ok(Some(owner)) = read_owner_file(&entry.path()) {
            if !owner_exited(&owner) {
                return true;
            }
        } else {
            return true;
        }
    }
    false
}

/// Active participant or exclusive maintenance ownership token. Released on drop.
pub struct AccessLease {
    token: String,
    target_dir: PathBuf,
    entry_name: String,
    released: bool,
}

impl AccessLease {
    pub fn token(&self) -> &str {
        &self.token
    }

    pub fn assert_active(&self) -> Result<()> {
        if self.released {
            return Err(Error::Access(
                "profile state access already released".into(),
            ));
        }
        let owner = read_owner_file(&self.target_dir.join(&self.entry_name))?;
        match owner {
            Some(o) if o.token == self.token => Ok(()),
            _ => Err(Error::Access(
                "profile state access lease was revoked".into(),
            )),
        }
    }

    pub fn release(&mut self) -> Result<()> {
        if self.released {
            return Ok(());
        }
        remove_file_ignoring_missing(&self.target_dir.join(&self.entry_name))?;
        remove_empty_dir_ignoring_busy(&self.target_dir);
        self.released = true;
        Ok(())
    }
}

impl Drop for AccessLease {
    fn drop(&mut self) {
        let _ = self.release();
    }
}

/// Exclusive maintenance lease binding destructive operations to one `userData` root.
pub struct MaintenanceLease {
    inner: AccessLease,
    root: PathBuf,
}

impl MaintenanceLease {
    pub fn assert_active(&self) -> Result<()> {
        self.inner.assert_active()
    }

    pub fn assert_profile(&self, profile_id: &str) -> Result<()> {
        if !is_valid_profile_id(profile_id) {
            return Err(Error::InvalidProfileId(profile_id.to_owned()));
        }
        self.assert_active()?;
        let data = profile_data_file(&self.root, profile_id);
        let db = profile_state_db_file(&self.root, profile_id);
        for p in [data, db] {
            match std::fs::symlink_metadata(&p) {
                Ok(m) if m.file_type().is_symlink() => {
                    return Err(Error::Access(format!(
                        "cannot operate on symlink: {}",
                        p.display()
                    )));
                }
                Ok(_) => {}
                Err(err) if err.kind() == std::io::ErrorKind::NotFound => {}
                Err(err) => return Err(Error::Io(err)),
            }
        }
        Ok(())
    }

    pub fn release(&mut self) -> Result<()> {
        self.inner.release()
    }
}

fn publish_owner(paths: &AccessPaths, exclusive: bool) -> Result<AccessLease> {
    let token = Uuid::new_v4().hyphenated().to_string();
    let candidate = paths.candidates.join(&token);
    let target = if exclusive {
        paths.maintenance.clone()
    } else {
        paths.participants.join(&token)
    };
    let entry_name = format!("{token}.owner");
    let owner_path = candidate.join(&entry_name);

    prepare_directory(&candidate, Some(0o700))?;
    let owner = AccessOwner {
        token: token.clone(),
        pid: std::process::id(),
        host: current_hostname(),
        platform: current_platform().to_owned(),
        pid_namespace: current_pid_namespace(),
        boot_identity: None,
        machine_identity: None,
        process_start_identity: None,
    };
    let payload = serde_json::to_vec(&owner)?;
    let mut published = false;
    let outcome = (|| -> Result<()> {
        let mut opts = std::fs::OpenOptions::new();
        opts.write(true).create_new(true);
        #[cfg(unix)]
        std::os::unix::fs::OpenOptionsExt::mode(&mut opts, 0o600);
        use std::io::Write;
        let mut f = opts.open(&owner_path)?;
        f.write_all(&payload)?;
        f.sync_all()?;
        drop(f);
        best_effort_sync_dir(&candidate);

        for attempt in 0..3 {
            match rename_with_windows_retry(&candidate, &target, || true) {
                Ok(()) => {
                    published = true;
                    break;
                }
                Err(err) if exclusive && attempt < 2 => {
                    reclaim_exited_owner(&target)?;
                    if attempt == 1 {
                        return Err(err);
                    }
                }
                Err(err) => return Err(err),
            }
        }
        if let Some(parent) = target.parent() {
            best_effort_sync_dir(parent);
        }
        best_effort_sync_dir(&paths.candidates);
        Ok(())
    })();

    if let Err(err) = outcome {
        if published {
            let _ = remove_file_ignoring_missing(&target.join(&entry_name));
            remove_empty_dir_ignoring_busy(&target);
        } else {
            let _ = remove_file_ignoring_missing(&owner_path);
            remove_empty_dir_ignoring_busy(&candidate);
        }
        return Err(err);
    }

    Ok(AccessLease {
        token,
        target_dir: target,
        entry_name,
        released: false,
    })
}

/// Acquires shared runtime admission. Fails if a live exclusive maintenance lock is active.
pub fn acquire_runtime_admission(user_data_path: &Path) -> Result<AccessLease> {
    let paths = AccessPaths::ensure(user_data_path)?;
    let mut lease = publish_owner(&paths, false)?;
    if let Err(err) = reclaim_exited_owner(&paths.maintenance) {
        let _ = lease.release();
        return Err(err);
    }
    Ok(lease)
}

/// Acquires exclusive maintenance ownership for recovery or offline migration.
pub fn acquire_maintenance(user_data_path: &Path) -> Result<MaintenanceLease> {
    let paths = AccessPaths::ensure(user_data_path)?;
    let mut lease = publish_owner(&paths, true)?;
    let check = (|| -> Result<()> {
        for entry in std::fs::read_dir(&paths.participants)? {
            let entry = entry?;
            reclaim_exited_owner(&entry.path())?;
        }
        Ok(())
    })();
    if let Err(err) = check {
        let _ = lease.release();
        return Err(err);
    }
    let root = paths
        .root
        .parent()
        .map(Path::to_path_buf)
        .unwrap_or_else(|| user_data_path.to_path_buf());
    Ok(MaintenanceLease { inner: lease, root })
}
