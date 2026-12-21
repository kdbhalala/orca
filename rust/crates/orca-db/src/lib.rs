//! SQLite storage foundation for Orca: PRAGMA policy, a dedicated writer thread, a small
//! read-only pool, schema write floor, file hardening and the journal file lock.
//! Ports `src/main/sqlite` and `native/journal-file-lock`; per-table code lives in other crates.

mod config;
mod db;
mod error;
pub mod foreign;
mod harden;
pub mod lock;
mod write_floor;

pub use config::DbConfig;
pub use db::{CheckpointMode, Db};
pub use error::{Error, Result};
pub use harden::harden_database_files;
pub use lock::{JournalLock, LockError, check_eligible};
pub use write_floor::{
    Migration, SchemaAccess, migrate_schema, schema_access, user_version, write_floor_after,
    write_write_floor,
};
