//! Immutable backup naming, creation (`VACUUM INTO`), listing, and rotation.
//!
//! Matches `src/main/persistence/profile-state/backup/profile-state-backup-*.ts`:
//! `<dbPath>.backup.<epochMs>-<uuidv4>.db`, keep 5, max 1/hour, retry after 1 minute.

use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use rusqlite::Connection;
use uuid::Uuid;

use crate::atomic::{best_effort_sync_dir, durable_write_temp_path, rename_with_windows_retry};
use crate::error::{Error, MAX_SAFE_JS_INTEGER, Result};
use crate::paths::profile_state_db_files;

pub const BACKUP_COUNT: usize = 5;
pub const BACKUP_INTERVAL: Duration = Duration::from_secs(60 * 60);
pub const BACKUP_RETRY: Duration = Duration::from_secs(60);

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BackupEntry {
    pub id: String,
    pub path: PathBuf,
    pub created_at_ms: i64,
}

fn now_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis()
        .min(MAX_SAFE_JS_INTEGER as u128) as i64
}

pub fn create_backup_id(epoch_ms: i64) -> Result<String> {
    if epoch_ms <= 0 || epoch_ms > MAX_SAFE_JS_INTEGER {
        return Err(Error::Backup(
            "backup timestamp must be a positive safe integer".into(),
        ));
    }
    Ok(format!("{epoch_ms}-{}", Uuid::new_v4().hyphenated()))
}

fn parse_backup_created_at(id: &str) -> Option<i64> {
    let (ts_str, uuid_str) = id.split_once('-')?;
    if ts_str.is_empty() || ts_str.starts_with('0') || !ts_str.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    let uuid = Uuid::parse_str(uuid_str).ok()?;
    if uuid.get_version_num() != 4 {
        return None;
    }
    let ts = ts_str.parse::<i64>().ok()?;
    if ts > 0 && ts <= MAX_SAFE_JS_INTEGER {
        Some(ts)
    } else {
        None
    }
}

pub fn backup_path(db_path: &Path, id: &str) -> Result<PathBuf> {
    if parse_backup_created_at(id).is_none() {
        return Err(Error::Backup(format!("invalid backup id: {id}")));
    }
    let mut name = db_path.as_os_str().to_owned();
    name.push(format!(".backup.{id}.db"));
    Ok(PathBuf::from(name))
}

/// Lists immutable backups sorted newest-first.
pub fn list_database_backups(db_path: &Path) -> Result<Vec<BackupEntry>> {
    let (Some(dir), Some(base)) = (db_path.parent(), db_path.file_name()) else {
        return Ok(Vec::new());
    };
    let entries = match std::fs::read_dir(dir) {
        Ok(e) => e,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(err) => return Err(Error::Io(err)),
    };
    let prefix = format!("{}.backup.", base.to_string_lossy());
    let mut out = Vec::new();
    for entry in entries.flatten() {
        let name = entry.file_name().to_string_lossy().into_owned();
        let Some(rest) = name.strip_prefix(&prefix) else {
            continue;
        };
        let Some(id) = rest.strip_suffix(".db") else {
            continue;
        };
        if let Some(created_at_ms) = parse_backup_created_at(id) {
            out.push(BackupEntry {
                id: id.to_owned(),
                path: entry.path(),
                created_at_ms,
            });
        }
    }
    out.sort_by(|a, b| {
        b.created_at_ms
            .cmp(&a.created_at_ms)
            .then_with(|| b.id.cmp(&a.id))
    });
    Ok(out)
}

/// Creates a consistent immutable backup using SQLite `VACUUM INTO`, fsync, and atomic rename.
pub fn create_database_backup(conn: &Connection, db_path: &Path) -> Result<BackupEntry> {
    let created_at_ms = now_ms();
    let id = create_backup_id(created_at_ms)?;
    let target = backup_path(db_path, &id)?;
    let tmp = durable_write_temp_path(&target, None);
    let tmp_str = tmp
        .to_str()
        .ok_or_else(|| Error::Backup("non-UTF-8 backup temp path".into()))?;
    let res = (|| -> Result<()> {
        conn.execute("VACUUM INTO ?1", [tmp_str])?;
        let file = std::fs::File::open(&tmp)?;
        file.sync_all()?;
        drop(file);
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let _ = std::fs::set_permissions(&tmp, std::fs::Permissions::from_mode(0o600));
        }
        rename_with_windows_retry(&tmp, &target, || true)?;
        if let Some(parent) = target.parent() {
            best_effort_sync_dir(parent);
        }
        Ok(())
    })();
    if let Err(err) = res {
        let _ = std::fs::remove_file(&tmp);
        return Err(err);
    }
    Ok(BackupEntry {
        id,
        path: target,
        created_at_ms,
    })
}

/// Deletes clean backups beyond `keep` newest entries (skipping any with active sidecars).
pub fn prune_database_backups(db_path: &Path, keep: usize) -> Result<usize> {
    let all = list_database_backups(db_path)?;
    let clean: Vec<&BackupEntry> = all
        .iter()
        .filter(|entry| {
            let Ok(meta) = std::fs::symlink_metadata(&entry.path) else {
                return false;
            };
            if !meta.file_type().is_file() {
                return false;
            }
            let files = profile_state_db_files(&entry.path);
            files[1..].iter().all(|sidecar| !sidecar.exists())
        })
        .collect();
    let mut removed = 0;
    for entry in clean.into_iter().skip(keep) {
        if std::fs::remove_file(&entry.path).is_ok() {
            removed += 1;
        }
    }
    Ok(removed)
}
