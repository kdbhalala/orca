//! `~/.orca/managed-hook-install.lock`, with the records `managed-hook-lock-{records,claims}.ts`
//! reads: a hard link to an owner file, released by renaming that owner file first. A dead owner
//! is taken over; an owner that cannot be verified is never stolen.

use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{Duration, Instant};

use serde_json::{Value, json};
use uuid::Uuid;

use super::InstallError;

const WAIT: Duration = Duration::from_secs(10);
const RETRY: Duration = Duration::from_millis(20);

pub(super) struct Lock {
    parent: PathBuf,
    token: String,
}

fn refused(reason: &str) -> InstallError {
    InstallError::Refused(format!("Orca's hook install lock {reason}"))
}

fn run(program: &str, args: &[&str]) -> Option<String> {
    let out = Command::new(program)
        .args(args)
        .env("LC_ALL", "C")
        .env("LANG", "C")
        .output()
        .ok()?;
    out.status
        .success()
        .then(|| String::from_utf8_lossy(&out.stdout).trim().to_owned())
        .filter(|s| !s.is_empty())
}

/// `Some(None)` means the process is gone; `None` means it cannot be told.
fn process_identity(pid: u32) -> Option<Option<String>> {
    if cfg!(target_os = "linux") {
        let stat = match fs::read_to_string(format!("/proc/{pid}/stat")) {
            Ok(stat) => stat,
            Err(e) if e.kind() == io::ErrorKind::NotFound => return Some(None),
            Err(_) => return None,
        };
        let ticks = stat.rsplit_once(')')?.1.split_whitespace().nth(19)?;
        let namespace = fs::read_link(format!("/proc/{pid}/ns/pid"))
            .map_or_else(|_| "unknown-namespace".into(), |p| p.display().to_string());
        let boot = fs::read_to_string("/proc/sys/kernel/random/boot_id")
            .map_or_else(|_| "unknown-boot".into(), |s| s.trim().to_owned());
        return Some(Some(format!("linux:{namespace}:{boot}:{ticks}")));
    }
    let boot = run("sysctl", &["-n", "kern.bootsessionuuid"]).unwrap_or("unknown-boot".into());
    let pid = pid.to_string();
    match run("ps", &["-o", "lstart=", "-o", "command=", "-p", &pid]) {
        Some(started) => Some(Some(format!("darwin:{boot}:{started}"))),
        None => run("kill", &["-0", &pid]).is_none().then_some(None),
    }
}

/// The token shared by every Orca of this user, so they recognize one another's locks.
#[cfg(unix)]
fn host_identity() -> Option<String> {
    use std::os::unix::fs::{DirBuilderExt as _, MetadataExt as _, OpenOptionsExt as _};
    // SAFETY: getuid has no preconditions.
    let uid = unsafe { libc::getuid() };
    let dir = PathBuf::from(format!("/var/tmp/orca-managed-hooks-{uid}"));
    let _ = fs::DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(&dir);
    let private = |path: &Path| {
        fs::symlink_metadata(path).is_ok_and(|m| m.uid() == uid && m.mode() & 0o077 == 0)
    };
    if !dir.is_dir() || !private(&dir) {
        return None;
    }
    let path = dir.join("host-id");
    if !path.exists() {
        let token = Uuid::new_v4().to_string();
        let draft = dir.join(format!("host-id-draft-{token}"));
        let written = fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .open(&draft)
            .and_then(|mut f| io::Write::write_all(&mut f, token.as_bytes()));
        if written.is_ok() {
            // Losing the race leaves the winner's token in place.
            let _ = fs::hard_link(&draft, &path);
        }
        let _ = fs::remove_file(&draft);
    }
    if !private(&path) {
        return None;
    }
    let token = fs::read_to_string(&path).ok()?;
    Uuid::parse_str(token.trim())
        .ok()
        .map(|_| format!("host-token:{}", token.trim()))
}

#[cfg(not(unix))]
fn host_identity() -> Option<String> {
    None
}

fn record(path: &Path) -> Option<Value> {
    serde_json::from_str(&fs::read_to_string(path).ok()?).ok()
}

fn owner_file(parent: &Path, token: &str) -> PathBuf {
    parent.join(format!("managed-hook-install.owner-{token}.json"))
}

/// Removes the lock that `token` holds. The owner-file rename elects one remover.
fn remove(parent: &Path, token: &str, host: &str, identity: &str) -> io::Result<bool> {
    let claim = Uuid::new_v4().to_string();
    let claim_file = parent.join(format!("managed-hook-install.claim-{token}-{claim}.json"));
    let claimed = parent.join(format!("managed-hook-install.claimed-{token}-{claim}.json"));
    fs::write(
        &claim_file,
        json!({ "ownerToken": token, "claimToken": claim, "pid": std::process::id(),
                "hostIdentity": host, "processIdentity": identity })
        .to_string(),
    )?;
    if fs::rename(owner_file(parent, token), &claimed).is_err() {
        fs::remove_file(&claim_file)?;
        return Ok(false);
    }
    let lock = parent.join("managed-hook-install.lock");
    if record(&lock).is_some_and(|owner| owner["token"] == token) {
        fs::remove_file(&lock)?;
    }
    fs::remove_file(&claimed)?;
    fs::remove_file(&claim_file)?;
    Ok(true)
}

impl Lock {
    pub(super) fn acquire(home: &Path) -> Result<Self, InstallError> {
        let parent = home.join(".orca");
        let fail = |e| InstallError::io(&parent, e);
        fs::create_dir_all(&parent).map_err(fail)?;
        let host = host_identity().ok_or_else(|| refused("has no host identity"))?;
        let pid = std::process::id();
        let identity = process_identity(pid)
            .flatten()
            .ok_or_else(|| refused("cannot identify this process"))?;
        let lock = parent.join("managed-hook-install.lock");
        let deadline = Instant::now() + WAIT;
        loop {
            let token = Uuid::new_v4().to_string();
            let owner = owner_file(&parent, &token);
            let draft = parent.join(format!("managed-hook-install.owner-draft-{token}.json"));
            let body = json!({ "token": token, "pid": pid, "hostIdentity": host,
                               "processIdentity": identity });
            fs::write(&draft, body.to_string()).map_err(fail)?;
            fs::rename(&draft, &owner).map_err(fail)?;
            match fs::hard_link(&owner, &lock) {
                Ok(()) => return Ok(Self { parent, token }),
                Err(e) => {
                    fs::remove_file(&owner).map_err(fail)?;
                    if e.kind() != io::ErrorKind::AlreadyExists {
                        return Err(fail(e));
                    }
                }
            }
            if let Some(held) = record(&lock) {
                if held["hostIdentity"].as_str() != Some(&host) {
                    return Err(refused("belongs to another host"));
                }
                let (Some(token), Some(holder)) = (
                    held["token"]
                        .as_str()
                        .filter(|t| Uuid::parse_str(t).is_ok()),
                    held["pid"].as_u64().and_then(|p| u32::try_from(p).ok()),
                ) else {
                    return Err(refused("has an unverifiable owner"));
                };
                let now =
                    process_identity(holder).ok_or_else(|| refused("owner cannot be verified"))?;
                if now.as_deref() != held["processIdentity"].as_str()
                    && remove(&parent, token, &host, &identity).map_err(fail)?
                {
                    continue;
                }
            } else if lock.exists() {
                return Err(refused("has an unverifiable owner"));
            }
            if Instant::now() >= deadline {
                return Err(refused("is still held"));
            }
            std::thread::sleep(RETRY);
        }
    }
}

impl Drop for Lock {
    fn drop(&mut self) {
        let identity = process_identity(std::process::id()).flatten();
        let released = match (host_identity(), identity) {
            (Some(host), Some(identity)) => remove(&self.parent, &self.token, &host, &identity),
            _ => Ok(false),
        };
        if !matches!(released, Ok(true)) {
            tracing::warn!("could not release the hook install lock: {released:?}");
        }
    }
}
