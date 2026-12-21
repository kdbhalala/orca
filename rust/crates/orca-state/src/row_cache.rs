//! Versioned keyed-JSON row cache matching `rust/spec/storage/keyed-json-row-cache.sql`
//! and `STORAGE.md` section 3.1.
//!
//! Used by `orca-github-cache.db` (schemaVersion 2) beside `profile-state.db`.
//! Disposable cache: schema version mismatch or corruption deletes the DB + sidecars and rebuilds.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use rusqlite::{Connection, OpenFlags, OptionalExtension, TransactionBehavior, params};
use serde_json::Value;

use crate::error::{Error, Result};
use crate::paths::profile_state_db_files;
use crate::schema::PROFILE_STATE_JOURNAL_SIZE_LIMIT_BYTES;

pub const GITHUB_CACHE_FILE_NAME: &str = "orca-github-cache.db";
pub const GITHUB_CACHE_SCHEMA_VERSION: i64 = 2;
pub const GITHUB_CACHE_ROUTINE_BUSY_TIMEOUT_MS: u64 = 25;
pub const GITHUB_CACHE_BARRIER_BUSY_TIMEOUT_MS: u64 = 500;
pub const GITHUB_CACHE_DEFAULT_TTL: Duration = Duration::from_secs(7 * 24 * 60 * 60);

const KEYED_CACHE_DDL: &str = "
CREATE TABLE IF NOT EXISTS meta(key TEXT PRIMARY KEY, value TEXT NOT NULL);
CREATE TABLE IF NOT EXISTS rows(key TEXT PRIMARY KEY, seq INTEGER NOT NULL, value TEXT NOT NULL);";

pub fn github_cache_db_file(profile_dir: &Path) -> PathBuf {
    profile_dir.join(GITHUB_CACHE_FILE_NAME)
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct GitHubCacheData {
    pub pr: BTreeMap<String, Value>,
    pub issue: BTreeMap<String, Value>,
}

impl GitHubCacheData {
    pub fn len(&self) -> usize {
        self.pr.len() + self.issue.len()
    }

    pub fn is_empty(&self) -> bool {
        self.pr.is_empty() && self.issue.is_empty()
    }
}

/// One row from `keyed-json-row-cache.sql`: `(key, seq, json_value)`.
pub type CacheRow = (String, i64, String);

#[derive(Debug, Clone)]
pub struct KeyedJsonRowCache {
    path: PathBuf,
    expected_version: i64,
    busy_timeout: Duration,
}

impl KeyedJsonRowCache {
    pub fn new(path: impl Into<PathBuf>, expected_version: i64, busy_timeout_ms: u64) -> Self {
        Self {
            path: path.into(),
            expected_version,
            busy_timeout: Duration::from_millis(busy_timeout_ms),
        }
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    /// Opens or rebuilds the cache file on mismatch/corruption. Returns `(conn, rebuilt)`.
    pub fn open_writable(&self) -> Result<(Connection, bool)> {
        if let Some(parent) = self.path.parent()
            && !parent.as_os_str().is_empty()
        {
            std::fs::create_dir_all(parent)?;
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                let _ = std::fs::set_permissions(parent, std::fs::Permissions::from_mode(0o700));
            }
        }
        match self.try_open_and_init() {
            Ok(outcome) => Ok(outcome),
            Err(err) if is_corrupt_or_mismatch(&err) => {
                delete_db_and_sidecars(&self.path);
                let (conn, _) = self.try_open_and_init()?;
                Ok((conn, true))
            }
            Err(err) => Err(err),
        }
    }

    /// Reads all rows without creating or modifying the database file.
    pub fn load_all_read_only(&self) -> Result<(Vec<CacheRow>, bool)> {
        if !self.path.exists() {
            return Ok((Vec::new(), false));
        }
        let conn = match Connection::open_with_flags(
            &self.path,
            OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX,
        ) {
            Ok(c) => c,
            Err(err) if is_sqlite_corrupt(&err) => return Ok((Vec::new(), true)),
            Err(err) => return Err(Error::Sqlite(err)),
        };
        conn.busy_timeout(self.busy_timeout)?;
        conn.execute_batch("PRAGMA foreign_keys = ON;")?;
        let Some(ver) = read_schema_version(&conn)? else {
            return Ok((Vec::new(), true));
        };
        if ver != self.expected_version {
            return Ok((Vec::new(), true));
        }
        let mut stmt = conn.prepare("SELECT key, seq, value FROM rows ORDER BY seq, key")?;
        let rows = stmt
            .query_map([], |row| {
                Ok((
                    row.get::<_, String>(0)?,
                    row.get::<_, i64>(1)?,
                    row.get::<_, String>(2)?,
                ))
            })?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        Ok((rows, false))
    }

    /// Atomically replaces the row set with changed rows only, deleting removed keys.
    pub fn replace_rows(&self, entries: &[(String, String)]) -> Result<()> {
        let (mut conn, _) = self.open_writable()?;
        let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let existing: BTreeMap<String, (i64, String)> = {
            let mut stmt = tx.prepare("SELECT key, seq, value FROM rows")?;
            stmt.query_map([], |row| {
                Ok((
                    row.get::<_, String>(0)?,
                    (row.get::<_, i64>(1)?, row.get::<_, String>(2)?),
                ))
            })?
            .collect::<rusqlite::Result<_>>()?
        };
        let mut next_seq: i64 = existing.values().map(|(s, _)| *s).max().unwrap_or(0) + 1;
        let mut kept = std::collections::HashSet::with_capacity(entries.len());

        for (key, value) in entries {
            kept.insert(key.as_str());
            match existing.get(key) {
                Some((_, old_val)) if old_val == value => continue,
                _ => {
                    tx.execute(
                        "INSERT INTO rows (key, seq, value) VALUES (?1, ?2, ?3)
                         ON CONFLICT(key) DO UPDATE SET seq = excluded.seq, value = excluded.value",
                        params![key, next_seq, value],
                    )?;
                    next_seq += 1;
                }
            }
        }
        for key in existing.keys() {
            if !kept.contains(key.as_str()) {
                tx.execute("DELETE FROM rows WHERE key = ?1", [key])?;
            }
        }
        tx.commit()?;
        orca_db::harden_database_files(&self.path);
        Ok(())
    }

    fn try_open_and_init(&self) -> Result<(Connection, bool)> {
        let mut conn = Connection::open_with_flags(
            &self.path,
            OpenFlags::SQLITE_OPEN_READ_WRITE
                | OpenFlags::SQLITE_OPEN_CREATE
                | OpenFlags::SQLITE_OPEN_NO_MUTEX,
        )?;
        conn.busy_timeout(self.busy_timeout)?;
        let table_count: i64 = conn.query_row(
            "SELECT COUNT(*) FROM sqlite_master WHERE type = 'table' AND name NOT LIKE 'sqlite_%'",
            [],
            |row| row.get(0),
        )?;
        if table_count == 0 {
            let _ = conn.execute_batch("PRAGMA auto_vacuum = INCREMENTAL;");
        }
        conn.execute_batch(&format!(
            "PRAGMA journal_mode = WAL;
             PRAGMA synchronous = NORMAL;
             PRAGMA journal_size_limit = {PROFILE_STATE_JOURNAL_SIZE_LIMIT_BYTES};
             PRAGMA cache_size = -2000;
             PRAGMA foreign_keys = ON;"
        ))?;

        let mut rebuilt = false;
        let has_meta: i64 = conn.query_row(
            "SELECT COUNT(*) FROM sqlite_master WHERE type = 'table' AND name = 'meta'",
            [],
            |row| row.get(0),
        )?;
        if has_meta > 0 {
            match read_schema_version(&conn)? {
                Some(v) if v == self.expected_version => {}
                _ => {
                    drop(conn);
                    delete_db_and_sidecars(&self.path);
                    rebuilt = true;
                    conn = Connection::open_with_flags(
                        &self.path,
                        OpenFlags::SQLITE_OPEN_READ_WRITE
                            | OpenFlags::SQLITE_OPEN_CREATE
                            | OpenFlags::SQLITE_OPEN_NO_MUTEX,
                    )?;
                    conn.busy_timeout(self.busy_timeout)?;
                    let _ = conn.execute_batch("PRAGMA auto_vacuum = INCREMENTAL;");
                    conn.execute_batch(&format!(
                        "PRAGMA journal_mode = WAL;
                         PRAGMA synchronous = NORMAL;
                         PRAGMA journal_size_limit = {PROFILE_STATE_JOURNAL_SIZE_LIMIT_BYTES};
                         PRAGMA cache_size = -2000;
                         PRAGMA foreign_keys = ON;"
                    ))?;
                }
            }
        }
        let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        tx.execute_batch(KEYED_CACHE_DDL)?;
        tx.execute(
            "INSERT OR REPLACE INTO meta (key, value) VALUES ('schema_version', ?1)",
            [self.expected_version.to_string()],
        )?;
        tx.commit()?;
        orca_db::harden_database_files(&self.path);
        Ok((conn, rebuilt))
    }
}

/// High-level GitHub PR/issue cache backed by `orca-github-cache.db` (schema version 2).
#[derive(Clone)]
pub struct GitHubCacheStore {
    cache: KeyedJsonRowCache,
}

impl GitHubCacheStore {
    pub fn for_profile_dir(profile_dir: &Path) -> Self {
        Self {
            cache: KeyedJsonRowCache::new(
                github_cache_db_file(profile_dir),
                GITHUB_CACHE_SCHEMA_VERSION,
                GITHUB_CACHE_ROUTINE_BUSY_TIMEOUT_MS,
            ),
        }
    }

    pub fn open_path(path: impl Into<PathBuf>, busy_timeout_ms: u64) -> Self {
        Self {
            cache: KeyedJsonRowCache::new(path, GITHUB_CACHE_SCHEMA_VERSION, busy_timeout_ms),
        }
    }

    pub fn path(&self) -> &Path {
        self.cache.path()
    }

    /// Loads PR/issue cache entries lazily. Returns `(data, rebuilt)`.
    pub fn load(&self) -> Result<(GitHubCacheData, bool)> {
        let (rows, rebuilt) = self.cache.load_all_read_only()?;
        let mut out = GitHubCacheData::default();
        if rebuilt {
            return Ok((out, true));
        }
        for (key, _seq, json_text) in rows {
            let Some((kind, entry_key)) = key.split_once('\0') else {
                continue;
            };
            let Ok(value) = serde_json::from_str::<Value>(&json_text) else {
                continue;
            };
            match kind {
                "pr" => {
                    out.pr.insert(entry_key.to_owned(), value);
                }
                "issue" => {
                    out.issue.insert(entry_key.to_owned(), value);
                }
                _ => {}
            }
        }
        Ok((out, false))
    }

    /// Saves PR/issue cache entries, evicting any entries older than `ttl` when timestamps exist.
    pub fn save_with_ttl(&self, data: &GitHubCacheData, ttl: Duration, now_ms: i64) -> Result<()> {
        let cutoff_ms = now_ms.saturating_sub(ttl.as_millis() as i64);
        let mut rows = Vec::with_capacity(data.len());
        for (kind, map) in [("pr", &data.pr), ("issue", &data.issue)] {
            for (k, v) in map {
                if let Some(ts) = entry_timestamp_ms(v)
                    && ts < cutoff_ms
                {
                    continue;
                }
                if let Ok(json_text) = serde_json::to_string(v) {
                    rows.push((format!("{kind}\0{k}"), json_text));
                }
            }
        }
        self.cache.replace_rows(&rows)
    }

    /// Evicts expired rows directly in SQLite and returns the number of removed rows.
    pub fn evict_expired(&self, ttl: Duration, now_ms: i64) -> Result<usize> {
        let (rows, rebuilt) = self.cache.load_all_read_only()?;
        if rebuilt || rows.is_empty() {
            return Ok(0);
        }
        let cutoff_ms = now_ms.saturating_sub(ttl.as_millis() as i64);
        let mut kept = Vec::with_capacity(rows.len());
        let mut removed = 0usize;
        for (k, _seq, v) in rows {
            let expired = serde_json::from_str::<Value>(&v)
                .ok()
                .and_then(|val| entry_timestamp_ms(&val))
                .is_some_and(|ts| ts < cutoff_ms);
            if expired {
                removed += 1;
            } else {
                kept.push((k, v));
            }
        }
        if removed > 0 {
            self.cache.replace_rows(&kept)?;
        }
        Ok(removed)
    }

    pub fn current_epoch_ms() -> i64 {
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_millis()
            .min(i64::MAX as u128) as i64
    }
}

fn entry_timestamp_ms(value: &Value) -> Option<i64> {
    let obj = value.as_object()?;
    for field in ["updatedAt", "fetchedAt", "cachedAt", "timestampMs"] {
        if let Some(ts) = obj.get(field).and_then(Value::as_i64) {
            return Some(ts);
        }
    }
    None
}

fn read_schema_version(conn: &Connection) -> Result<Option<i64>> {
    let has_meta: i64 = conn.query_row(
        "SELECT COUNT(*) FROM sqlite_master WHERE type = 'table' AND name = 'meta'",
        [],
        |row| row.get(0),
    )?;
    if has_meta == 0 {
        return Ok(None);
    }
    let raw: Option<String> = conn
        .query_row(
            "SELECT value FROM meta WHERE key = 'schema_version'",
            [],
            |row| row.get(0),
        )
        .optional()?;
    Ok(raw.and_then(|s| s.parse::<i64>().ok()))
}

fn delete_db_and_sidecars(path: &Path) {
    for p in profile_state_db_files(path) {
        let _ = std::fs::remove_file(p);
    }
}

fn is_sqlite_corrupt(err: &rusqlite::Error) -> bool {
    if let rusqlite::Error::SqliteFailure(ffi, msg) = err {
        let code = ffi.extended_code.get() & 0xff;
        if matches!(code, 11 | 26) {
            return true;
        }
        if let Some(m) = msg {
            return m.contains("malformed") || m.contains("not a database");
        }
    }
    false
}

fn is_corrupt_or_mismatch(err: &Error) -> bool {
    matches!(err, Error::Sqlite(s) if is_sqlite_corrupt(s))
}
