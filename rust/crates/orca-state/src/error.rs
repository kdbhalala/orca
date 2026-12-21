//! Typed error hierarchy for `orca-state`.

use std::path::PathBuf;

/// Maximum integer JS (`node:sqlite` `SqliteIntegerReader`) can read back safely (`2^53 - 1`).
pub const MAX_SAFE_JS_INTEGER: i64 = (1_i64 << 53) - 1;

#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error(transparent)]
    Db(#[from] orca_db::Error),
    #[error("sqlite: {0}")]
    Sqlite(#[from] rusqlite::Error),
    #[error("io: {0}")]
    Io(#[from] std::io::Error),
    #[error("json: {0}")]
    Json(#[from] serde_json::Error),
    #[error("invalid profile id: {0}")]
    InvalidProfileId(String),
    #[error(
        "profile state database belongs to a different profile (expected {expected}, found {found})"
    )]
    IdentityMismatch { expected: String, found: String },
    #[error("profile state database requires a newer version of Orca (user_version={version})")]
    NewerSchema { version: i64 },
    #[error("unsupported profile state database schema version: {version}")]
    UnsupportedSchema { version: i64 },
    #[error("profile state database schema validation failed: {0}")]
    SchemaValidation(String),
    #[error("profile state database does not support WAL/SHM in {directory}: {message}")]
    WalShmUnsupported { directory: PathBuf, message: String },
    #[error("profile state authority marker exists but database is missing: {0}")]
    AuthorityMissing(PathBuf),
    #[error("corrupt profile state document (domain={domain:?}): {message}")]
    CorruptDocument {
        domain: Option<String>,
        message: String,
    },
    #[error("profile state revision conflict (expected {expected}, actual {actual})")]
    RevisionConflict { expected: i64, actual: i64 },
    #[error("integer value {0} exceeds JS safe integer range (0..=2^53-1)")]
    UnsafeInteger(i64),
    #[error("profile state database is read-only")]
    ReadOnly,
    #[error("profile state access denied: {0}")]
    Access(String),
    #[error("invalid profile state backup: {0}")]
    Backup(String),
    #[error("invalid profile index: {0}")]
    ProfileIndex(String),
    #[error("invalid domain mutation: {0}")]
    InvalidMutation(String),
    #[error("profile state writer task panicked or closed")]
    Closed,
}

impl Error {
    pub(crate) fn corrupt(domain: impl Into<Option<String>>, message: impl Into<String>) -> Self {
        Self::CorruptDocument {
            domain: domain.into(),
            message: message.into(),
        }
    }

    pub(crate) fn is_wal_shm_error(err: &rusqlite::Error) -> bool {
        if let rusqlite::Error::SqliteFailure(ffi, _) = err {
            let code = ffi.extended_code.get();
            // SQLITE_PROTOCOL (15) and SQLITE_IOERR_SHM* codes from profile-state-database.ts.
            matches!(code, 15 | 4618 | 4874 | 5130 | 5386)
        } else {
            false
        }
    }
}

pub type Result<T> = std::result::Result<T, Error>;
