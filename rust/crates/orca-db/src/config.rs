use std::time::Duration;

use rusqlite::{Connection, OpenFlags};

use crate::error::{Error, Result};

/// Defaults follow TASKS.md T06: a pool of 3-6 MiB, so the page cache is 2 MiB per connection.
/// The orchestration DB asks for more (writer 32 MiB, readers 16 MiB) via these fields.
#[derive(Debug, Clone)]
pub struct DbConfig {
    pub readers: usize,
    /// Pending write jobs before `write` waits (backpressure, never unbounded memory).
    pub write_queue: usize,
    pub writer_cache_kib: u32,
    pub reader_cache_kib: u32,
    /// src/main/runtime/orchestration/db/orchestration-db.ts:96 (`busy_timeout = 5000`).
    pub busy_timeout: Duration,
    /// SQLite's default 1000 pages (~4 MiB WAL). The TS main-side backstop is 10_000 pages
    /// (orchestration-checkpoint-thread.ts:25) only because a checkpoint worker runs beside it.
    pub wal_autocheckpoint_pages: u32,
    /// orchestration-db.ts:100: truncate the WAL back to 8 MiB after a checkpoint.
    pub journal_size_limit_bytes: u64,
}

impl Default for DbConfig {
    fn default() -> Self {
        Self {
            readers: 2,
            write_queue: 256,
            writer_cache_kib: 2000,
            reader_cache_kib: 2000,
            busy_timeout: Duration::from_millis(5000),
            wal_autocheckpoint_pages: 1000,
            journal_size_limit_bytes: 8 * 1024 * 1024,
        }
    }
}

impl DbConfig {
    pub(crate) fn validate(&self) -> Result<()> {
        if self.readers == 0 {
            return Err(Error::Config("readers must be at least 1"));
        }
        if self.write_queue == 0 {
            return Err(Error::Config("write_queue must be at least 1"));
        }
        if self.readers > tokio::sync::Semaphore::MAX_PERMITS
            || self.write_queue > tokio::sync::Semaphore::MAX_PERMITS
        {
            return Err(Error::Config("channel or pool exceeds Tokio capacity"));
        }
        if self.busy_timeout.as_millis() > i32::MAX as u128
            || self.journal_size_limit_bytes > i64::MAX as u64
            || [
                self.reader_cache_kib,
                self.writer_cache_kib,
                self.wal_autocheckpoint_pages,
            ]
            .iter()
            .any(|&n| n == 0 || n > i32::MAX as u32)
        {
            return Err(Error::Config("invalid SQLite PRAGMA bounds"));
        }
        Ok(())
    }
}

/// Mirrors orchestration-db.ts:96-103, in the same order. `foreign_keys = ON` is the node:sqlite
/// `DatabaseSync` default (enableForeignKeyConstraints), which every TS store relied on.
/// `auto_vacuum` only takes effect on a new file; an existing file keeps its mode.
pub(crate) fn open_writer(path: &std::path::Path, config: &DbConfig) -> Result<Connection> {
    let conn = Connection::open_with_flags(
        path,
        OpenFlags::SQLITE_OPEN_READ_WRITE
            | OpenFlags::SQLITE_OPEN_CREATE
            | OpenFlags::SQLITE_OPEN_NO_MUTEX,
    )?;
    // busy_timeout first, so opening beside another connection's checkpoint waits, not fails.
    conn.busy_timeout(config.busy_timeout)?;
    conn.execute_batch(&format!(
        "PRAGMA auto_vacuum = INCREMENTAL;
         PRAGMA journal_mode = WAL;
         PRAGMA synchronous = NORMAL;
         PRAGMA journal_size_limit = {};
         PRAGMA temp_store = MEMORY;
         PRAGMA cache_size = -{};
         PRAGMA foreign_keys = ON;
         PRAGMA wal_autocheckpoint = {};",
        config.journal_size_limit_bytes, config.writer_cache_kib, config.wal_autocheckpoint_pages
    ))?;
    Ok(conn)
}

/// orchestration-reader-entry.ts:39-40: read-only, own busy timeout and cache_size.
/// No `mmap_size`: orchestration-db.ts:93-95 documents the Windows/SIGBUS hazards.
pub(crate) fn open_reader(path: &std::path::Path, config: &DbConfig) -> Result<Connection> {
    let conn = Connection::open_with_flags(
        path,
        OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX,
    )?;
    conn.busy_timeout(config.busy_timeout)?;
    conn.execute_batch(&format!(
        "PRAGMA synchronous = NORMAL;
         PRAGMA temp_store = MEMORY;
         PRAGMA cache_size = -{};
         PRAGMA foreign_keys = ON;",
        config.reader_cache_kib
    ))?;
    Ok(conn)
}
