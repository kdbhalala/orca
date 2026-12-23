//! Opens or creates the database. A file this build does not know is never changed.
use crate::{DATABASE_FILE, Error};
use rusqlite::{Connection, OpenFlags};
use std::{fs, path::Path};

/// Generated from the TypeScript schema (rust-chat-journal-assets.test.ts).
pub(crate) const SCHEMA: &str = include_str!("../assets/schema.sql");
const VERSION: i64 = 2;
/// Today's older single-file journal; importing it is not ported.
const LEGACY_FILE: &str = "agent-session-journal.db";

fn private(path: &Path, mode: u32) -> std::io::Result<()> {
    #[cfg(unix)]
    fs::set_permissions(path, std::os::unix::fs::PermissionsExt::from_mode(mode))?;
    #[cfg(not(unix))]
    let _ = (path, mode);
    Ok(())
}

/// The writer lock. SQLite's own byte locks stay SQLite's: this is a separate file.
fn lock(dir: &Path) -> Result<fs::File, Error> {
    let mut options = fs::OpenOptions::new();
    options.create(true).truncate(false).write(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
    let file = options.open(dir.join(format!("{DATABASE_FILE}.writer.lock")))?;
    match file.try_lock() {
        Ok(()) => Ok(file),
        Err(fs::TryLockError::WouldBlock) => Err(Error::Locked),
        Err(fs::TryLockError::Error(e)) => Err(e.into()),
    }
}

/// Returns the writer lock; the database at `dir` then has the current schema.
pub fn prepare(dir: &Path) -> Result<fs::File, Error> {
    fs::create_dir_all(dir)?;
    private(dir, 0o700)?;
    let held = lock(dir)?;
    let path = dir.join(DATABASE_FILE);
    let version = if path.exists() {
        let probe = Connection::open_with_flags(&path, OpenFlags::SQLITE_OPEN_READ_ONLY)?;
        probe.query_row("PRAGMA user_version", [], |r| r.get::<_, i64>(0))?
    } else if dir.join(LEGACY_FILE).exists() {
        return Err(Error::Legacy);
    } else {
        0
    };
    match version {
        VERSION => {}
        0 => create(&path)?,
        other => return Err(Error::Schema(other)),
    }
    Ok(held)
}

fn create(path: &Path) -> Result<(), Error> {
    let mut options = fs::OpenOptions::new();
    options.create(true).truncate(false).write(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
    drop(options.open(path)?);
    private(path, 0o600)?;
    let conn = Connection::open(path)?;
    let objects: i64 = conn.query_row("SELECT count(*) FROM sqlite_schema", [], |r| r.get(0))?;
    if objects != 0 {
        return Err(Error::Schema(0));
    }
    // Both must precede the first table.
    conn.execute_batch("PRAGMA auto_vacuum=INCREMENTAL; PRAGMA journal_mode=WAL;")?;
    conn.execute_batch(&format!("BEGIN IMMEDIATE;\n{SCHEMA}\nCOMMIT;"))?;
    Ok(())
}
