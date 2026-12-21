//! OS-specific profile directory resolution and storage path classification.
//!
//! Matches `rust/spec/storage/STORAGE.md` section 2, `src/main/orca-profiles/profile-storage-paths.ts`,
//! `src/shared/orca-profiles/profile-state-storage-paths.ts`, and `src/main/orcad/host-runtime/orcad-app-paths.ts`.

use std::path::{Path, PathBuf};

use crate::error::{Error, Result};

pub const DEFAULT_LOCAL_ORCA_PROFILE_ID: &str = "local-default";
pub const DEFAULT_LOCAL_ORCA_PROFILE_NAME: &str = "Personal";
pub const PROFILE_STATE_DATABASE_FILE_NAME: &str = "profile-state.db";
pub const LEGACY_DATA_FILE_NAME: &str = "orca-data.json";
pub const PROFILE_INDEX_FILE_NAME: &str = "orca-profile-index.json";
pub const PROFILE_DIRECTORY_NAME: &str = "profiles";
pub const PROFILE_MOVE_INTENT_DIRECTORY_NAME: &str = "profile-move-intents";
pub const PROFILE_BROWSER_SESSION_META_FILE_NAME: &str = "browser-session-meta.json";
pub const LEGACY_BACKUP_COUNT: usize = 5;

/// Runtime mode controlling default `userData` directory resolution.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AppPathMode {
    /// Packaged desktop app (`~/Library/Application Support/orca`, `%APPDATA%\orca`, `$XDG_CONFIG_HOME/orca`).
    Desktop,
    /// Dev desktop app (`.../orca-dev` on macOS/Linux/Windows).
    DesktopDev,
    /// Headless `orcad` daemon (`$ORCA_USER_DATA`, else `$XDG_DATA_HOME/Orca`, else `~/.orca`).
    HeadlessOrcad,
}

/// Validates a profile ID against `^[A-Za-z0-9][A-Za-z0-9_-]{0,127}$` to prevent path traversal.
pub fn is_valid_profile_id(profile_id: &str) -> bool {
    let bytes = profile_id.as_bytes();
    if bytes.is_empty() || bytes.len() > 128 {
        return false;
    }
    bytes[0].is_ascii_alphanumeric()
        && bytes[1..]
            .iter()
            .all(|b| b.is_ascii_alphanumeric() || *b == b'_' || *b == b'-')
}

pub fn validate_profile_id(profile_id: &str) -> Result<()> {
    if is_valid_profile_id(profile_id) {
        Ok(())
    } else {
        Err(Error::InvalidProfileId(profile_id.to_owned()))
    }
}

/// Resolves the platform `appData` base directory from process environment.
pub fn resolve_app_data_path() -> Result<PathBuf> {
    let home = std::env::var_os("HOME")
        .or_else(|| std::env::var_os("USERPROFILE"))
        .map(PathBuf::from);
    let xdg_config = non_empty_env("XDG_CONFIG_HOME");
    let app_data = non_empty_env("APPDATA");
    let user_profile = non_empty_env("USERPROFILE");
    resolve_app_data_path_from(
        cfg!(target_os = "macos"),
        cfg!(target_os = "windows"),
        home.as_deref(),
        xdg_config.as_deref(),
        app_data.as_deref(),
        user_profile.as_deref(),
    )
}

/// Pure helper for testing OS-specific `appData` resolution without mutating process env.
pub fn resolve_app_data_path_from(
    is_macos: bool,
    is_windows: bool,
    home: Option<&Path>,
    xdg_config_home: Option<&Path>,
    app_data: Option<&Path>,
    user_profile: Option<&Path>,
) -> Result<PathBuf> {
    if is_macos {
        return home
            .map(|h| h.join("Library").join("Application Support"))
            .ok_or_else(|| Error::ProfileIndex("HOME is not set".into()));
    }
    if is_windows {
        if let Some(ad) = app_data.filter(|p| !p.as_os_str().is_empty()) {
            return Ok(ad.to_path_buf());
        }
        if let Some(up) = user_profile.filter(|p| !p.as_os_str().is_empty()) {
            return Ok(up.join("AppData").join("Roaming"));
        }
        return Err(Error::ProfileIndex(
            "Neither APPDATA nor USERPROFILE is set".into(),
        ));
    }
    if let Some(xdg) = xdg_config_home.filter(|p| !p.as_os_str().is_empty()) {
        return Ok(xdg.to_path_buf());
    }
    home.map(|h| h.join(".config"))
        .ok_or_else(|| Error::ProfileIndex("Neither XDG_CONFIG_HOME nor HOME is set".into()))
}

/// Resolves the `userData` directory for the given runtime mode.
pub fn resolve_user_data_path(mode: AppPathMode) -> Result<PathBuf> {
    let explicit = non_empty_env("ORCA_USER_DATA");
    let xdg_data = non_empty_env("XDG_DATA_HOME");
    let home = std::env::var_os("HOME")
        .or_else(|| std::env::var_os("USERPROFILE"))
        .map(PathBuf::from);
    if mode == AppPathMode::HeadlessOrcad {
        return resolve_headless_user_data_from(
            explicit.as_deref(),
            xdg_data.as_deref(),
            home.as_deref(),
        );
    }
    if let Some(override_dir) = explicit {
        return Ok(override_dir);
    }
    let app_data = resolve_app_data_path()?;
    let leaf = match mode {
        AppPathMode::Desktop => "orca",
        AppPathMode::DesktopDev => "orca-dev",
        AppPathMode::HeadlessOrcad => "Orca",
    };
    Ok(app_data.join(leaf))
}

/// Pure helper matching `src/main/orcad/host-runtime/orcad-app-paths.ts:17-24`.
pub fn resolve_headless_user_data_from(
    orca_user_data: Option<&Path>,
    xdg_data_home: Option<&Path>,
    home: Option<&Path>,
) -> Result<PathBuf> {
    if let Some(explicit) = orca_user_data.filter(|p| !p.as_os_str().is_empty()) {
        return Ok(explicit.to_path_buf());
    }
    if let Some(xdg) = xdg_data_home.filter(|p| !p.as_os_str().is_empty()) {
        return Ok(xdg.join("Orca"));
    }
    home.map(|h| h.join(".orca")).ok_or_else(|| {
        Error::ProfileIndex("Neither ORCA_USER_DATA, XDG_DATA_HOME, nor HOME is set".into())
    })
}

fn non_empty_env(name: &str) -> Option<PathBuf> {
    let value = std::env::var_os(name)?;
    let trimmed = value.to_string_lossy();
    if trimmed.trim().is_empty() {
        None
    } else {
        Some(PathBuf::from(value))
    }
}

pub fn profile_index_path(user_data_path: &Path) -> PathBuf {
    user_data_path.join(PROFILE_INDEX_FILE_NAME)
}

pub fn profiles_dir(user_data_path: &Path) -> PathBuf {
    user_data_path.join(PROFILE_DIRECTORY_NAME)
}

pub fn profile_move_intent_dir(user_data_path: &Path) -> PathBuf {
    user_data_path.join(PROFILE_MOVE_INTENT_DIRECTORY_NAME)
}

pub fn profile_dir(user_data_path: &Path, profile_id: &str) -> PathBuf {
    profiles_dir(user_data_path).join(profile_id)
}

pub fn profile_data_file(user_data_path: &Path, profile_id: &str) -> PathBuf {
    profile_dir(user_data_path, profile_id).join(LEGACY_DATA_FILE_NAME)
}

pub fn profile_state_db_file(user_data_path: &Path, profile_id: &str) -> PathBuf {
    profile_dir(user_data_path, profile_id).join(PROFILE_STATE_DATABASE_FILE_NAME)
}

pub fn profile_browser_session_meta_file(user_data_path: &Path, profile_id: &str) -> PathBuf {
    profile_dir(user_data_path, profile_id).join(PROFILE_BROWSER_SESSION_META_FILE_NAME)
}

pub fn legacy_data_file_path(user_data_path: &Path) -> PathBuf {
    user_data_path.join(LEGACY_DATA_FILE_NAME)
}

pub fn legacy_backup_path(user_data_path: &Path, index: usize) -> PathBuf {
    let mut name = legacy_data_file_path(user_data_path).into_os_string();
    name.push(format!(".bak.{index}"));
    PathBuf::from(name)
}

pub fn profile_backup_path(profile_data: &Path, index: usize) -> PathBuf {
    let mut name = profile_data.as_os_str().to_owned();
    name.push(format!(".bak.{index}"));
    PathBuf::from(name)
}

pub fn profile_state_authority_marker_path(db_path: &Path) -> PathBuf {
    let mut name = db_path.as_os_str().to_owned();
    name.push(".authority");
    PathBuf::from(name)
}

/// Primary first: recovery must remove it before any journal can be replayed.
pub fn profile_state_db_files(db_path: &Path) -> [PathBuf; 4] {
    let with_suffix = |suffix: &str| {
        let mut name = db_path.as_os_str().to_owned();
        name.push(suffix);
        PathBuf::from(name)
    };
    [
        db_path.to_path_buf(),
        with_suffix("-wal"),
        with_suffix("-shm"),
        with_suffix("-journal"),
    ]
}

pub fn has_profile_state_database_files(db_path: &Path) -> bool {
    profile_state_db_files(db_path).iter().any(|p| p.exists())
}

/// Any entry (including a symlink) at the reserved marker path proves SQLite authority was established.
pub fn has_profile_state_authority_marker(db_path: &Path) -> Result<bool> {
    match std::fs::symlink_metadata(profile_state_authority_marker_path(db_path)) {
        Ok(_) => Ok(true),
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => Ok(false),
        Err(err) => Err(Error::Io(err)),
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StorageClassification {
    JsonOnly,
    SqliteOnly,
    Both,
    Neither,
}

pub fn classify_profile_state_storage(data_file: &Path, db_file: &Path) -> StorageClassification {
    let has_json = data_file.exists();
    let has_db = has_profile_state_database_files(db_file);
    match (has_json, has_db) {
        (true, true) => StorageClassification::Both,
        (true, false) => StorageClassification::JsonOnly,
        (false, true) => StorageClassification::SqliteOnly,
        (false, false) => StorageClassification::Neither,
    }
}
