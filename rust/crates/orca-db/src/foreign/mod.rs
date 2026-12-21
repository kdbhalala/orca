//! Read-only access to other apps' SQLite files. A source is never written, not even its `-shm`:
//! it is read through an immutable handle, or through a private temp copy while a WAL is live.
//! Nothing here logs, and `Secret` keeps private values out of `Debug` output.

pub mod chromium_paths;
pub mod cookies;
#[cfg(target_os = "macos")]
pub mod imessage;
pub mod opencode;
mod snapshot;

use std::collections::HashSet;
use std::ffi::OsString;

use rusqlite::types::ValueRef;
use rusqlite::{Connection, Row};

pub use snapshot::read_database;

/// Reads an environment variable; injected so path rules are testable for every OS.
pub type Env<'a> = &'a dyn Fn(&str) -> Option<OsString>;

pub fn process_env(name: &str) -> Option<OsString> {
    std::env::var_os(name)
}

#[derive(Debug, thiserror::Error)]
pub enum ForeignError {
    #[error("database does not exist")]
    NotFound,
    #[error("the operating system denied access to the database")]
    PermissionDenied,
    #[error("database is a symlink or not a regular file")]
    NotRegularFile,
    #[error("database is larger than the {limit}-byte copy limit")]
    TooLarge { limit: u64 },
    #[error("database is locked by another program")]
    Busy,
    #[error("database kept changing while it was read")]
    Changed,
    #[error("the Messages chat no longer matches the connected account")]
    ChatChanged,
    #[error("the Messages chat participants changed")]
    ParticipantsChanged,
    #[error("reader panicked")]
    Panicked,
    #[error("sqlite: {0}")]
    Sqlite(#[from] rusqlite::Error),
    #[error("io: {0}")]
    Io(std::io::Error),
}

pub type Result<T> = std::result::Result<T, ForeignError>;

/// A private value from another app. `Debug` never prints it.
#[derive(Clone, PartialEq, Eq)]
pub struct Secret<T>(pub T);

impl<T> std::fmt::Debug for Secret<T> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("[redacted]")
    }
}

/// Runs a reader from this module on tokio's blocking pool.
pub async fn run<T, F>(job: F) -> Result<T>
where
    T: Send + 'static,
    F: FnOnce() -> Result<T> + Send + 'static,
{
    tokio::task::spawn_blocking(job)
        .await
        .map_err(|_| ForeignError::Panicked)?
}

/// Column names of `table` (a constant, never input); empty when the table does not exist.
fn columns(conn: &Connection, table: &str) -> Result<HashSet<String>> {
    let mut stmt = conn.prepare("SELECT name FROM pragma_table_info(?)")?;
    let names = stmt.query_map([table], |row| row.get(0))?;
    Ok(names.collect::<rusqlite::Result<_>>()?)
}

// Foreign schemas do not guarantee cell types, so a wrong type reads as absent, not as an error.
fn text(row: &Row<'_>, column: &str) -> rusqlite::Result<Option<String>> {
    Ok(match row.get_ref(column)? {
        ValueRef::Text(bytes) => std::str::from_utf8(bytes).ok().map(str::to_owned),
        _ => None,
    })
}

fn bytes(row: &Row<'_>, column: &str) -> rusqlite::Result<Vec<u8>> {
    Ok(match row.get_ref(column)? {
        ValueRef::Text(bytes) | ValueRef::Blob(bytes) => bytes.to_vec(),
        _ => Vec::new(),
    })
}

fn number(row: &Row<'_>, column: &str) -> rusqlite::Result<Option<f64>> {
    Ok(match row.get_ref(column)? {
        ValueRef::Integer(value) => Some(value as f64),
        ValueRef::Real(value) => Some(value),
        _ => None,
    })
}

fn integer(row: &Row<'_>, column: &str) -> rusqlite::Result<Option<i64>> {
    Ok(match row.get_ref(column)? {
        ValueRef::Integer(value) => Some(value),
        ValueRef::Real(value) => Some(value as i64),
        _ => None,
    })
}
