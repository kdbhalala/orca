//! Instance lock: `orcad.lock` in the data root, same record shape as the Node orcad.
use serde_json::{Value, json};
use std::{
    fs, io,
    path::{Path, PathBuf},
    time::{SystemTime, UNIX_EPOCH},
};

pub const LOCK_FILE: &str = "orcad.lock";

#[derive(Debug, thiserror::Error)]
pub enum LockError {
    #[error("Another orcad (pid {0}) holds the instance lock")]
    Held(u32),
    #[error("The orcad instance lock at {0} is unreadable; stop orcad and remove it manually")]
    Unreadable(PathBuf),
    #[error("Cannot write the orcad instance lock: {0}")]
    Io(#[from] io::Error),
}

pub struct InstanceLock {
    path: PathBuf,
    nonce: String,
}

impl Drop for InstanceLock {
    fn drop(&mut self) {
        let mine = fs::read(&self.path)
            .ok()
            .and_then(|b| serde_json::from_slice::<Value>(&b).ok())
            .is_some_and(|v| v["nonce"] == self.nonce.as_str());
        if mine {
            let _ = fs::remove_file(&self.path);
        }
    }
}

#[cfg(unix)]
fn pid_alive(pid: u32) -> bool {
    use nix::{errno::Errno, sys::signal::kill, unistd::Pid};
    i32::try_from(pid)
        .is_ok_and(|p| matches!(kill(Pid::from_raw(p), None), Ok(()) | Err(Errno::EPERM)))
}

#[cfg(windows)]
fn pid_alive(pid: u32) -> bool {
    use windows_sys::Win32::Foundation::CloseHandle;
    use windows_sys::Win32::System::Threading::{OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION};
    // SAFETY: the handle is checked for null and closed exactly once.
    unsafe {
        let h = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid);
        if h.is_null() {
            return false;
        }
        CloseHandle(h);
        true
    }
}

fn identity() -> String {
    #[cfg(unix)]
    return nix::unistd::getuid().to_string();
    #[cfg(not(unix))]
    return std::env::var("USERNAME").unwrap_or_else(|_| "unknown".into());
}

/// ISO-8601 UTC with milliseconds, as JS `toISOString` writes it.
pub fn iso_now() -> String {
    let d = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default();
    let (secs, ms) = (d.as_secs() as i64, d.subsec_millis());
    let (days, rem) = (secs.div_euclid(86_400), secs.rem_euclid(86_400));
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = yoe + era * 400 + i64::from(month <= 2);
    format!(
        "{year:04}-{month:02}-{day:02}T{:02}:{:02}:{:02}.{ms:03}Z",
        rem / 3600,
        rem % 3600 / 60,
        rem % 60
    )
}

fn stage_and_link(path: &Path, body: &str) -> io::Result<()> {
    let staged = path.with_extension(format!("staged-{}", uuid::Uuid::new_v4()));
    fs::write(&staged, body)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(&staged, fs::Permissions::from_mode(0o600))?;
    }
    let linked = fs::hard_link(&staged, path);
    let _ = fs::remove_file(&staged);
    linked
}

/// Reclaims a lock whose holder pid is gone; refuses a live or unreadable one.
pub fn acquire(root: &Path, version: &str) -> Result<InstanceLock, LockError> {
    fs::create_dir_all(root)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(root, fs::Permissions::from_mode(0o700))?;
    }
    let path = root.join(LOCK_FILE);
    let nonce = uuid::Uuid::new_v4().to_string();
    let record = json!({
        "pid": std::process::id(), "startedAtMs": null, "identity": identity(),
        "version": version, "acquiredAt": iso_now(), "nonce": nonce, "role": "orcad",
    })
    .to_string();
    for _ in 0..2 {
        match stage_and_link(&path, &record) {
            Ok(()) => return Ok(InstanceLock { path, nonce }),
            Err(e) if e.kind() == io::ErrorKind::AlreadyExists => {}
            Err(e) => return Err(e.into()),
        }
        let held: Value = fs::read(&path)
            .ok()
            .filter(|b| b.len() <= 64 * 1024)
            .and_then(|b| serde_json::from_slice(&b).ok())
            .ok_or_else(|| LockError::Unreadable(path.clone()))?;
        match held["pid"].as_u64().and_then(|p| u32::try_from(p).ok()) {
            Some(p) if pid_alive(p) => return Err(LockError::Held(p)),
            Some(_) => {
                let _ = fs::remove_file(&path);
            }
            None => return Err(LockError::Unreadable(path)),
        }
    }
    Err(LockError::Io(io::Error::other("lock contended")))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn live_holder_blocks_and_dead_holder_is_reclaimed() {
        let dir = tempfile::tempdir().expect("tmp");
        let first = acquire(dir.path(), "t").expect("first");
        assert!(
            matches!(acquire(dir.path(), "t"), Err(LockError::Held(p)) if p == std::process::id())
        );
        drop(first);
        assert!(!dir.path().join(LOCK_FILE).exists());
        fs::write(dir.path().join(LOCK_FILE), r#"{"pid":4000000,"nonce":"x"}"#).expect("write");
        acquire(dir.path(), "t").expect("reclaim dead pid");
    }

    #[test]
    fn iso_matches_js_shape() {
        let s = iso_now();
        assert_eq!((s.len(), &s[10..11], &s[19..20]), (24, "T", "."));
    }
}
