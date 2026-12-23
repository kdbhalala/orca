//! High-level async `ProfileStateStore` built on `orca-db`.
//!
//! Guarantees zero SQLite calls on the UI thread, refuses writes to newer schemas
//! (`user_version > 3`) without modifying the file header, honors existing Electron Orca
//! profile databases unchanged, and exposes typed Phase 1 read/write methods.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use orca_core::models::settings::SettingsSnapshot;
use orca_core::models::workspace::{FolderWorkspace, ProjectGroup, RepoSummary};
use orca_db::{CheckpointMode, Db, DbConfig};
use rusqlite::{Connection, OpenFlags};
use serde::de::DeserializeOwned;
use serde_json::Value;

use crate::atomic::ensure_profile_state_authority_marker;
use crate::backup::{
    BACKUP_COUNT, BackupEntry, create_database_backup, list_database_backups,
    prune_database_backups,
};
use crate::documents::{
    ProfileStateRawSnapshot, WriteOutcome, import_json_in_tx, read_domains_raw, read_snapshot_raw,
    write_domains_in_tx,
};
use crate::error::{Error, Result};
use crate::paths::{
    has_profile_state_authority_marker, profile_state_db_file, validate_profile_id,
};
use crate::schema::{
    PROFILE_STATE_BUSY_TIMEOUT_MS, PROFILE_STATE_DATABASE_SCHEMA_VERSION,
    configure_writable_pragmas, ensure_document_parts_tables, migrate_profile_state_schema,
    read_revision, user_version, verify_empty_schema, verify_integrity,
    verify_profile_state_schema,
};
use crate::types::{
    AgentHookSettings, DomainMutation, ProjectSummary, WorkspaceCatalogSnapshot,
    WorkspaceCatalogUpdate, WorkspaceSessionSnapshot, domains,
};

pub type WriteResult = WriteOutcome;

enum Backend {
    Writable(Db),
    /// Read-only connection for newer schemas (`user_version > 3`) or offline-access mode.
    ReadOnly(Arc<Mutex<Connection>>),
}

struct CachedSettings {
    revision: i64,
    value: Option<SettingsSnapshot>,
}

/// Thread-safe handle to one profile's `profile-state.db`.
#[derive(Clone)]
pub struct ProfileStateStore {
    path: PathBuf,
    profile_id: String,
    read_only: bool,
    backend: Arc<Backend>,
    settings_cache: Arc<Mutex<Option<CachedSettings>>>,
}

impl ProfileStateStore {
    /// Opens `<userData>/profiles/<profileId>/profile-state.db` with default pool settings.
    pub async fn open_profile(
        user_data_path: &Path,
        profile_id: impl Into<String>,
    ) -> Result<Self> {
        let profile_id = profile_id.into();
        validate_profile_id(&profile_id)?;
        let db_path = profile_state_db_file(user_data_path, &profile_id);
        crate::import::import_legacy_profile(user_data_path, &profile_id).await?;
        Self::open(db_path, profile_id).await
    }

    pub async fn open(path: impl Into<PathBuf>, profile_id: impl Into<String>) -> Result<Self> {
        Self::open_with_config(path, profile_id, DbConfig::default()).await
    }

    /// Opens or initializes `profile-state.db`. Probes existing files read-only first so
    /// unknown/newer/corrupt files are never modified by `journal_mode = WAL`.
    pub async fn open_with_config(
        path: impl Into<PathBuf>,
        profile_id: impl Into<String>,
        config: DbConfig,
    ) -> Result<Self> {
        let path = path.into();
        let profile_id = profile_id.into();
        validate_profile_id(&profile_id)?;

        let marker_exists = has_profile_state_authority_marker(&path)?;
        if marker_exists && !path.exists() {
            return Err(Error::AuthorityMissing(path));
        }

        // Probe read-only before calling `orca_db::Db::open` (which sets WAL mode).
        let stored_version = if path.exists() {
            let probe_path = path.clone();
            let probe_pid = profile_id.clone();
            tokio::task::spawn_blocking(move || probe_existing(&probe_path, &probe_pid))
                .await
                .map_err(|_| Error::Closed)??
        } else {
            if let Some(parent) = path.parent()
                && !parent.as_os_str().is_empty()
            {
                std::fs::create_dir_all(parent)?;
            }
            0
        };

        if stored_version > PROFILE_STATE_DATABASE_SCHEMA_VERSION {
            let conn = open_read_only_connection(&path)?;
            return Ok(Self {
                path,
                profile_id,
                read_only: true,
                backend: Arc::new(Backend::ReadOnly(Arc::new(Mutex::new(conn)))),
                settings_cache: Arc::new(Mutex::new(None)),
            });
        }

        let db = Db::open(&path, config).await.map_err(map_db_error)?;
        let pid_for_init = profile_id.clone();
        let db_path_for_init = path.clone();
        db.write(move |conn| {
            let version = user_version(conn).map_err(to_db_io)?;
            if version == 0 {
                verify_empty_schema(conn).map_err(to_db_io)?;
            } else if version > 0 && version <= PROFILE_STATE_DATABASE_SCHEMA_VERSION {
                verify_profile_state_schema(conn, &pid_for_init, version).map_err(to_db_io)?;
            } else {
                return Err(orca_db::Error::SchemaReadOnly);
            }
            migrate_profile_state_schema(conn, version, &pid_for_init).map_err(to_db_io)?;
            configure_writable_pragmas(conn).map_err(to_db_io)?;
            ensure_document_parts_tables(conn).map_err(to_db_io)?;
            orca_db::harden_database_files(&db_path_for_init);
            Ok(())
        })
        .await
        .map_err(from_db_err)?;

        Ok(Self {
            path,
            profile_id,
            read_only: false,
            backend: Arc::new(Backend::Writable(db)),
            settings_cache: Arc::new(Mutex::new(None)),
        })
    }

    /// Opens an existing `profile-state.db` strictly read-only (for offline-access / CLI readers).
    /// Never migrates, creates sidecars, or modifies file headers.
    pub async fn open_read_only(
        path: impl Into<PathBuf>,
        profile_id: impl Into<String>,
        verify_integrity_check: bool,
    ) -> Result<Self> {
        let path = path.into();
        let profile_id = profile_id.into();
        validate_profile_id(&profile_id)?;
        if !path.exists() {
            return Err(Error::Io(std::io::Error::new(
                std::io::ErrorKind::NotFound,
                format!("profile state database does not exist: {}", path.display()),
            )));
        }
        let open_path = path.clone();
        let open_pid = profile_id.clone();
        let conn = tokio::task::spawn_blocking(move || -> Result<Connection> {
            let conn = open_read_only_connection(&open_path)?;
            let version = user_version(&conn)?;
            if verify_integrity_check || version > PROFILE_STATE_DATABASE_SCHEMA_VERSION {
                verify_integrity(&conn)?;
            }
            if version > PROFILE_STATE_DATABASE_SCHEMA_VERSION {
                return Err(Error::NewerSchema { version });
            }
            if version != PROFILE_STATE_DATABASE_SCHEMA_VERSION {
                return Err(Error::UnsupportedSchema { version });
            }
            verify_profile_state_schema(&conn, &open_pid, version)?;
            Ok(conn)
        })
        .await
        .map_err(|_| Error::Closed)??;

        Ok(Self {
            path,
            profile_id,
            read_only: true,
            backend: Arc::new(Backend::ReadOnly(Arc::new(Mutex::new(conn)))),
            settings_cache: Arc::new(Mutex::new(None)),
        })
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    pub fn profile_id(&self) -> &str {
        &self.profile_id
    }

    pub fn is_read_only(&self) -> bool {
        self.read_only
    }

    /// Writes `profile-state.db.authority` (`sqlite\n`) durably before admitting first SQLite writes.
    pub fn ensure_authority_marker(&self) -> Result<()> {
        if self.read_only {
            return Err(Error::ReadOnly);
        }
        ensure_profile_state_authority_marker(&self.path)
    }

    pub async fn revision(&self) -> Result<i64> {
        self.with_reader(read_revision).await
    }

    pub async fn read_domain_json(&self, domain: &str) -> Result<Option<(i64, String)>> {
        let domain = domain.to_owned();
        let (rev, mut map) = self
            .with_reader(move |conn| read_domains_raw(conn, &[domain.as_str()]))
            .await?;
        Ok(map.pop_first().map(|(_, v)| (rev, v)))
    }

    pub async fn read_domains_json(
        &self,
        domains: &[&str],
    ) -> Result<(i64, BTreeMap<String, String>)> {
        let owned: Vec<String> = domains.iter().map(|s| (*s).to_owned()).collect();
        self.with_reader(move |conn| {
            let refs: Vec<&str> = owned.iter().map(String::as_str).collect();
            read_domains_raw(conn, &refs)
        })
        .await
    }

    pub async fn read_snapshot_raw(&self) -> Result<ProfileStateRawSnapshot> {
        self.with_reader(read_snapshot_raw).await
    }

    pub async fn write_domains(
        &self,
        expected_revision: i64,
        mutations: Vec<DomainMutation>,
    ) -> Result<WriteResult> {
        let outcome = self
            .with_writer_tx(move |tx| write_domains_in_tx(tx, expected_revision, &mutations))
            .await?;
        if outcome.changed
            && outcome
                .changed_domains
                .iter()
                .any(|d| d == domains::SETTINGS)
        {
            *lock(&self.settings_cache) = None;
        }
        Ok(outcome)
    }

    pub async fn import_json(
        &self,
        raw_json: String,
        expected_revision: Option<i64>,
    ) -> Result<i64> {
        let rev = self
            .with_writer_tx(move |tx| import_json_in_tx(tx, &raw_json, expected_revision, None))
            .await?;
        *lock(&self.settings_cache) = None;
        Ok(rev)
    }

    // --- Typed Phase 1 API: Settings ---

    pub async fn read_settings(&self) -> Result<(i64, Option<SettingsSnapshot>)> {
        let (rev, map) = self.read_domains_json(&[domains::SETTINGS]).await?;
        let parsed = match map.get(domains::SETTINGS) {
            Some(raw) => Some(serde_json::from_str::<SettingsSnapshot>(raw)?),
            None => None,
        };
        *lock(&self.settings_cache) = Some(CachedSettings {
            revision: rev,
            value: parsed.clone(),
        });
        Ok((rev, parsed))
    }

    pub async fn cached_settings(&self) -> Result<(i64, Option<SettingsSnapshot>)> {
        let current_rev = self.revision().await?;
        {
            let guard = lock(&self.settings_cache);
            if let Some(entry) = guard.as_ref()
                && entry.revision == current_rev
            {
                return Ok((entry.revision, entry.value.clone()));
            }
        }
        self.read_settings().await
    }

    pub async fn write_settings(
        &self,
        expected_revision: i64,
        settings: &SettingsSnapshot,
    ) -> Result<WriteResult> {
        let mutation = DomainMutation::set_typed(domains::SETTINGS, settings)?;
        let res = self
            .write_domains(expected_revision, vec![mutation])
            .await?;
        *lock(&self.settings_cache) = Some(CachedSettings {
            revision: res.revision,
            value: Some(settings.clone()),
        });
        Ok(res)
    }

    pub async fn update_settings<F>(&self, f: F) -> Result<WriteResult>
    where
        F: FnOnce(&mut SettingsSnapshot),
    {
        let (rev, existing) = self.read_settings().await?;
        let mut settings = existing.unwrap_or_default();
        f(&mut settings);
        self.write_settings(rev, &settings).await
    }

    pub async fn read_agent_hook_settings(&self) -> Result<AgentHookSettings> {
        let (_, settings) = self.read_settings().await?;
        Ok(AgentHookSettings::from_settings(settings.as_ref()))
    }

    // --- Typed Phase 1 API: Workspace / Project Catalog ---

    pub async fn read_workspace_catalog(&self) -> Result<WorkspaceCatalogSnapshot> {
        let (revision, map) = self
            .read_domains_json(&[
                domains::REPOS,
                domains::PROJECTS,
                domains::PROJECT_GROUPS,
                domains::FOLDER_WORKSPACES,
                domains::WORKTREE_META,
                domains::SSH_TARGETS,
            ])
            .await?;
        Ok(WorkspaceCatalogSnapshot {
            revision,
            repos: decode_or_default(map.get(domains::REPOS))?,
            projects: decode_or_default(map.get(domains::PROJECTS))?,
            project_groups: decode_or_default(map.get(domains::PROJECT_GROUPS))?,
            folder_workspaces: decode_or_default(map.get(domains::FOLDER_WORKSPACES))?,
            worktree_meta: decode_or_default(map.get(domains::WORKTREE_META))?,
            ssh_targets: decode_or_default(map.get(domains::SSH_TARGETS))?,
        })
    }

    /// Applies `change` to a fresh catalog and writes it, again if another writer saved first.
    /// The inner error is the refusal of `change`; on success, returns the catalog as written.
    pub async fn update_workspace_catalog<E>(
        &self,
        mut change: impl FnMut(
            &mut WorkspaceCatalogSnapshot,
        ) -> std::result::Result<WorkspaceCatalogUpdate, E>,
    ) -> Result<std::result::Result<WorkspaceCatalogSnapshot, E>> {
        let mut attempt = 1;
        loop {
            let mut catalog = self.read_workspace_catalog().await?;
            let update = match change(&mut catalog) {
                Ok(update) => update,
                Err(refused) => return Ok(Err(refused)),
            };
            match self
                .write_workspace_catalog(catalog.revision, &update)
                .await
            {
                Ok(written) => {
                    catalog.revision = written.revision;
                    return Ok(Ok(catalog));
                }
                Err(Error::RevisionConflict { .. }) if attempt < 5 => attempt += 1,
                Err(error) => return Err(error),
            }
        }
    }

    pub async fn write_workspace_catalog(
        &self,
        expected_revision: i64,
        update: &WorkspaceCatalogUpdate,
    ) -> Result<WriteResult> {
        let mut mutations = Vec::new();
        if let Some(repos) = &update.repos {
            mutations.push(DomainMutation::set_typed(domains::REPOS, repos)?);
        }
        if let Some(projects) = &update.projects {
            mutations.push(DomainMutation::set_typed(domains::PROJECTS, projects)?);
        }
        if let Some(groups) = &update.project_groups {
            mutations.push(DomainMutation::set_typed(domains::PROJECT_GROUPS, groups)?);
        }
        if let Some(folders) = &update.folder_workspaces {
            mutations.push(DomainMutation::set_typed(
                domains::FOLDER_WORKSPACES,
                folders,
            )?);
        }
        if let Some(meta) = &update.worktree_meta {
            mutations.push(DomainMutation::set_typed(domains::WORKTREE_META, meta)?);
        }
        if let Some(ssh) = &update.ssh_targets {
            mutations.push(DomainMutation::set_typed(domains::SSH_TARGETS, ssh)?);
        }
        self.write_domains(expected_revision, mutations).await
    }

    pub async fn read_repos(&self) -> Result<(i64, Vec<RepoSummary>)> {
        let (rev, map) = self.read_domains_json(&[domains::REPOS]).await?;
        Ok((rev, decode_or_default(map.get(domains::REPOS))?))
    }

    pub async fn read_projects(&self) -> Result<(i64, Vec<ProjectSummary>)> {
        let (rev, map) = self.read_domains_json(&[domains::PROJECTS]).await?;
        Ok((rev, decode_or_default(map.get(domains::PROJECTS))?))
    }

    pub async fn read_project_groups(&self) -> Result<(i64, Vec<ProjectGroup>)> {
        let (rev, map) = self.read_domains_json(&[domains::PROJECT_GROUPS]).await?;
        Ok((rev, decode_or_default(map.get(domains::PROJECT_GROUPS))?))
    }

    pub async fn read_folder_workspaces(&self) -> Result<(i64, Vec<FolderWorkspace>)> {
        let (rev, map) = self
            .read_domains_json(&[domains::FOLDER_WORKSPACES])
            .await?;
        Ok((rev, decode_or_default(map.get(domains::FOLDER_WORKSPACES))?))
    }

    // --- Typed Phase 1 API: Tab / Session State ---

    pub async fn read_workspace_session(&self) -> Result<(i64, Option<WorkspaceSessionSnapshot>)> {
        let (rev, map) = self
            .read_domains_json(&[domains::WORKSPACE_SESSION])
            .await?;
        let parsed = match map.get(domains::WORKSPACE_SESSION) {
            Some(raw) => Some(serde_json::from_str::<WorkspaceSessionSnapshot>(raw)?),
            None => None,
        };
        Ok((rev, parsed))
    }

    pub async fn write_workspace_session(
        &self,
        expected_revision: i64,
        session: &WorkspaceSessionSnapshot,
    ) -> Result<WriteResult> {
        let mutation = DomainMutation::set_typed(domains::WORKSPACE_SESSION, session)?;
        self.write_domains(expected_revision, vec![mutation]).await
    }

    pub async fn read_workspace_sessions_by_host(&self) -> Result<(i64, BTreeMap<String, Value>)> {
        let (rev, map) = self
            .read_domains_json(&[domains::WORKSPACE_SESSIONS_BY_HOST_ID])
            .await?;
        Ok((
            rev,
            decode_or_default(map.get(domains::WORKSPACE_SESSIONS_BY_HOST_ID))?,
        ))
    }

    // --- Maintenance & Backups ---

    pub async fn create_backup(&self) -> Result<BackupEntry> {
        let path = self.path.clone();
        self.with_reader(move |conn| create_database_backup(conn, &path))
            .await
    }

    pub fn list_backups(&self) -> Result<Vec<BackupEntry>> {
        list_database_backups(&self.path)
    }

    pub fn prune_backups(&self) -> Result<usize> {
        prune_database_backups(&self.path, BACKUP_COUNT)
    }

    pub async fn checkpoint(&self, mode: CheckpointMode) -> Result<()> {
        match self.backend.as_ref() {
            Backend::Writable(db) => Ok(db.checkpoint(mode).await?),
            Backend::ReadOnly(_) => Err(Error::ReadOnly),
        }
    }

    pub fn clear_cache(&self) {
        *lock(&self.settings_cache) = None;
    }

    pub async fn shrink_memory(&self) -> Result<()> {
        self.clear_cache();
        match self.backend.as_ref() {
            Backend::Writable(db) => Ok(db.shrink_memory().await?),
            Backend::ReadOnly(conn) => {
                let conn = conn.clone();
                tokio::task::spawn_blocking(move || {
                    let _ = lock(&conn).execute_batch("PRAGMA shrink_memory");
                })
                .await
                .map_err(|_| Error::Closed)
            }
        }
    }

    pub async fn close(self) -> Result<()> {
        self.clear_cache();
        match Arc::try_unwrap(self.backend) {
            Ok(Backend::Writable(db)) => Ok(db.close().await?),
            Ok(Backend::ReadOnly(conn)) => {
                drop(conn);
                Ok(())
            }
            Err(_) => Ok(()),
        }
    }

    async fn with_reader<T, F>(&self, job: F) -> Result<T>
    where
        T: Send + 'static,
        F: FnOnce(&Connection) -> Result<T> + Send + 'static,
    {
        match self.backend.as_ref() {
            Backend::Writable(db) => db
                .read(move |conn| job(conn).map_err(to_db_io))
                .await
                .map_err(from_db_err),
            Backend::ReadOnly(conn) => {
                let conn = conn.clone();
                tokio::task::spawn_blocking(move || job(&lock(&conn)))
                    .await
                    .map_err(|_| Error::Closed)?
            }
        }
    }

    async fn with_writer_tx<T, F>(&self, job: F) -> Result<T>
    where
        T: Send + 'static,
        F: FnOnce(&rusqlite::Transaction<'_>) -> Result<T> + Send + 'static,
    {
        if self.read_only {
            return Err(Error::ReadOnly);
        }
        match self.backend.as_ref() {
            Backend::Writable(db) => db
                .write_tx(move |tx| job(tx).map_err(to_db_io))
                .await
                .map_err(from_db_err),
            Backend::ReadOnly(_) => Err(Error::ReadOnly),
        }
    }
}

fn open_read_only_connection(path: &Path) -> Result<Connection> {
    let conn = Connection::open_with_flags(
        path,
        OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX,
    )
    .map_err(|err| map_sqlite_open_err(path, err))?;
    conn.busy_timeout(Duration::from_millis(PROFILE_STATE_BUSY_TIMEOUT_MS))?;
    conn.execute_batch("PRAGMA foreign_keys = ON;")?;
    Ok(conn)
}

fn probe_existing(path: &Path, profile_id: &str) -> Result<i64> {
    let conn = open_read_only_connection(path)?;
    let version = user_version(&conn)?;
    verify_integrity(&conn)?;
    if version > PROFILE_STATE_DATABASE_SCHEMA_VERSION {
        return Ok(version);
    }
    if version == 0 {
        verify_empty_schema(&conn)?;
    } else if version > 0 {
        verify_profile_state_schema(&conn, profile_id, version)?;
    } else {
        return Err(Error::UnsupportedSchema { version });
    }
    Ok(version)
}

fn decode_or_default<T: DeserializeOwned + Default>(raw: Option<&String>) -> Result<T> {
    match raw {
        Some(s) => Ok(serde_json::from_str(s)?),
        None => Ok(T::default()),
    }
}

fn map_sqlite_open_err(path: &Path, err: rusqlite::Error) -> Error {
    if Error::is_wal_shm_error(&err) {
        Error::WalShmUnsupported {
            directory: path.parent().map(Path::to_path_buf).unwrap_or_default(),
            message: err.to_string(),
        }
    } else {
        Error::Sqlite(err)
    }
}

fn map_db_error(err: orca_db::Error) -> Error {
    match err {
        orca_db::Error::Sqlite(s) if Error::is_wal_shm_error(&s) => Error::WalShmUnsupported {
            directory: PathBuf::new(),
            message: s.to_string(),
        },
        other => Error::Db(other),
    }
}

/// Bridges typed `orca_state::Error` through `orca_db::Error::Io` without losing its variant.
struct WrappedError(Error);

impl std::fmt::Debug for WrappedError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        std::fmt::Debug::fmt(&self.0, f)
    }
}

impl std::fmt::Display for WrappedError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        std::fmt::Display::fmt(&self.0, f)
    }
}

impl std::error::Error for WrappedError {}

fn to_db_io(err: Error) -> orca_db::Error {
    match err {
        Error::Db(db_err) => db_err,
        Error::Sqlite(sql_err) => orca_db::Error::Sqlite(sql_err),
        other => orca_db::Error::Io(std::io::Error::other(WrappedError(other))),
    }
}

fn from_db_err(err: orca_db::Error) -> Error {
    match err {
        orca_db::Error::Io(io) => match io.downcast::<WrappedError>() {
            Ok(wrapped) => wrapped.0,
            Err(io) => Error::Io(io),
        },
        other => Error::Db(other),
    }
}

fn lock<T>(mutex: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}
