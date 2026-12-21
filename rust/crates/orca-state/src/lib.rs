//! Profile-state SQLite authority, cross-process access locking, profile directory resolution,
//! backup rotation, and atomic snapshot writes for Orca (T07).
//!
//! Built on [`orca_db`] (dedicated writer thread, bounded read-only pool, file hardening).
//! Honors `rust/spec/storage/profile-state.sql` and `STORAGE.md` section 4.1 so existing Electron
//! Orca profile databases open and update without a schema version bump or write-floor table.

pub mod access;
pub mod atomic;
pub mod automation_runs;
pub mod backup;
pub mod documents;
pub mod error;
pub mod parts;
pub mod paths;
pub mod schema;
pub mod store;
pub mod types;

pub use atomic::{
    AtomicSnapshotWriter, AtomicSnapshotWriterOptions, durable_write_temp_path,
    ensure_profile_state_authority_marker, remove_stale_temp_files, write_file_durable,
    write_file_durable_sync,
};
pub use backup::{
    BACKUP_COUNT, BACKUP_INTERVAL, BACKUP_RETRY, BackupEntry, create_backup_id,
    create_database_backup, list_database_backups, prune_database_backups,
};
pub use error::{Error, Result};
pub use paths::{
    AppPathMode, DEFAULT_LOCAL_ORCA_PROFILE_ID, DEFAULT_LOCAL_ORCA_PROFILE_NAME,
    LEGACY_BACKUP_COUNT, LEGACY_DATA_FILE_NAME, PROFILE_DIRECTORY_NAME, PROFILE_INDEX_FILE_NAME,
    PROFILE_MOVE_INTENT_DIRECTORY_NAME, PROFILE_STATE_DATABASE_FILE_NAME, StorageClassification,
    classify_profile_state_storage, has_profile_state_authority_marker,
    has_profile_state_database_files, is_valid_profile_id, legacy_backup_path,
    legacy_data_file_path, profile_backup_path, profile_browser_session_meta_file,
    profile_data_file, profile_dir, profile_index_path, profile_move_intent_dir,
    profile_state_authority_marker_path, profile_state_db_file, profile_state_db_files,
    profiles_dir, resolve_app_data_path, resolve_user_data_path,
};
pub use store::{ProfileStateStore, WriteResult};
pub use types::{
    AgentHookSettings, DomainMutation, ORCA_PROFILE_INDEX_SCHEMA_VERSION, OrcaProfileAvatar,
    OrcaProfileIndex, OrcaProfileKind, OrcaProfileSummary, ProjectSummary,
    WorkspaceCatalogSnapshot, WorkspaceCatalogUpdate, WorkspaceSessionSnapshot, load_profile_index,
    normalize_profile_index, save_profile_index,
};
