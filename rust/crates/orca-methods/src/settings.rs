//! Settings (`settings.get`, `settings.update`) and client UI state (`ui.get`, `ui.set`)
//! backed by `orca-state::ProfileStateStore` with an in-memory fallback for DB-less tests.

use std::path::PathBuf;
use std::sync::{Arc, RwLock};

use orca_core::models::settings::{SettingsGetResult, SettingsSnapshot};
use orca_rpc::RpcError;
use orca_state::{DomainMutation, ProfileStateStore, types::domains};
use serde_json::{Map, Value, json};
use tokio::sync::OnceCell;

use crate::error::{from_state_error, invalid_argument, runtime_error};
use crate::quick_commands::{KEY, Update};
use crate::{Deps, MethodRouter};

/// The profile database behind `settings.*` and `ui.*`.
#[derive(Clone, Default)]
pub struct Profile {
    open: Option<ProfileStateStore>,
    /// Data root whose database the first write creates.
    create: Option<Arc<(PathBuf, OnceCell<ProfileStateStore>)>>,
    /// Why writes are refused; never answer them from memory, which would lose them.
    refused: Option<Arc<str>>,
}

impl Profile {
    /// `orcad serve --desktop`: opens a current database, never migrates or overwrites another
    /// version, and leaves a missing one to the first write.
    pub async fn desktop(root: PathBuf) -> Self {
        let path = orca_state::profile_state_db_file(&root, "default");
        if !path.is_file() {
            return Self {
                create: Some(Arc::new((root, OnceCell::new()))),
                ..Self::default()
            };
        }
        let open = match ProfileStateStore::open_read_only(&path, "default", false).await {
            Ok(_) => ProfileStateStore::open_profile(&root, "default").await,
            // Readable, but every write fails with the store's read-only error.
            Err(orca_state::Error::NewerSchema { .. }) => {
                ProfileStateStore::open(&path, "default").await
            }
            Err(error) => Err(error),
        };
        match open {
            Ok(open) => Self::from(open),
            Err(error) => Self {
                refused: Some(format!("Settings are read-only: {error}").into()),
                ..Self::default()
            },
        }
    }

    /// The store that already exists, if any.
    pub fn store(&self) -> Option<&ProfileStateStore> {
        self.open
            .as_ref()
            .or_else(|| self.create.as_ref().and_then(|c| c.1.get()))
    }

    async fn for_write(&self) -> Result<Option<&ProfileStateStore>, RpcError> {
        if let Some(reason) = &self.refused {
            return Err(runtime_error(reason.to_string()));
        }
        if let Some(create) = &self.create {
            let (root, cell) = &**create;
            return cell
                .get_or_try_init(|| ProfileStateStore::open_profile(root, "default"))
                .await
                .map(Some)
                .map_err(from_state_error);
        }
        Ok(self.open.as_ref())
    }
}

impl From<ProfileStateStore> for Profile {
    fn from(open: ProfileStateStore) -> Self {
        Self {
            open: Some(open),
            ..Self::default()
        }
    }
}

fn merge_object(base: &mut Map<String, Value>, patch: &Map<String, Value>) {
    for (k, v) in patch {
        if v.is_null() {
            base.remove(k);
        } else {
            base.insert(k.clone(), v.clone());
        }
    }
}

pub(crate) async fn read_settings(
    state: Option<&ProfileStateStore>,
    fallback: &Arc<RwLock<SettingsSnapshot>>,
) -> Result<SettingsSnapshot, RpcError> {
    if let Some(state) = state {
        let (_, settings) = state.read_settings().await.map_err(from_state_error)?;
        return Ok(settings.unwrap_or_default());
    }
    Ok(fallback.read().map(|g| g.clone()).unwrap_or_default())
}

async fn write_settings(
    state: Option<&ProfileStateStore>,
    fallback: &Arc<RwLock<SettingsSnapshot>>,
    change: impl Fn(&mut SettingsSnapshot) -> Result<(), RpcError>,
) -> Result<SettingsSnapshot, RpcError> {
    if let Some(state) = state {
        for attempt in 0..2 {
            let (rev, current) = state.read_settings().await.map_err(from_state_error)?;
            let mut updated = current.unwrap_or_default();
            change(&mut updated)?;
            match state.write_settings(rev, &updated).await {
                Ok(_) => return Ok(updated),
                Err(orca_state::Error::RevisionConflict { .. }) if attempt == 0 => continue,
                Err(err) => return Err(from_state_error(err)),
            }
        }
    }

    let mut guard = fallback
        .write()
        .map_err(|_| runtime_error("Settings unavailable"))?;
    let mut updated = guard.clone();
    change(&mut updated)?;
    *guard = updated.clone();
    Ok(updated)
}

async fn read_ui(
    state: Option<&ProfileStateStore>,
    fallback: &Arc<RwLock<Map<String, Value>>>,
) -> Result<Map<String, Value>, RpcError> {
    if let Some(state) = state {
        let (_, map) = state
            .read_domains_json(&[domains::UI])
            .await
            .map_err(from_state_error)?;
        let Some(raw) = map.get(domains::UI) else {
            return Ok(Map::new());
        };
        let value: Value = serde_json::from_str(raw)
            .map_err(|e| runtime_error(format!("Invalid persisted ui JSON: {e}")))?;
        return Ok(value.as_object().cloned().unwrap_or_default());
    }
    Ok(fallback.read().map(|g| g.clone()).unwrap_or_default())
}

async fn write_ui(
    state: Option<&ProfileStateStore>,
    fallback: &Arc<RwLock<Map<String, Value>>>,
    patch: &Map<String, Value>,
) -> Result<Map<String, Value>, RpcError> {
    if let Some(state) = state {
        for attempt in 0..2 {
            let (rev, map) = state
                .read_domains_json(&[domains::UI])
                .await
                .map_err(from_state_error)?;
            let mut obj: Map<String, Value> = match map.get(domains::UI) {
                Some(raw) => serde_json::from_str::<Value>(raw)
                    .map_err(|e| runtime_error(format!("Invalid persisted ui JSON: {e}")))?
                    .as_object()
                    .cloned()
                    .unwrap_or_default(),
                None => Map::new(),
            };
            merge_object(&mut obj, patch);
            let mutation = DomainMutation::set_typed(domains::UI, &Value::Object(obj.clone()))
                .map_err(from_state_error)?;
            match state.write_domains(rev, vec![mutation]).await {
                Ok(_) => return Ok(obj),
                Err(orca_state::Error::RevisionConflict { .. }) if attempt == 0 => continue,
                Err(err) => return Err(from_state_error(err)),
            }
        }
    }

    let mut obj = fallback.read().map(|g| g.clone()).unwrap_or_default();
    merge_object(&mut obj, patch);
    if let Ok(mut guard) = fallback.write() {
        *guard = obj.clone();
    }
    Ok(obj)
}

pub fn register(router: &mut MethodRouter, deps: &Deps) {
    for (name, write) in [
        ("settings.getTerminalQuickCommands", false),
        ("settings.updateTerminalQuickCommands", true),
    ] {
        let profile = deps.profile.clone();
        let fallback = deps.settings_fallback.clone();
        router.insert(
            name,
            Arc::new(move |params, caller| {
                let profile = profile.clone();
                let fallback = fallback.clone();
                let legacy = matches!(caller, orca_rpc::Caller::Paired(_));
                Box::pin(async move {
                    let mut settings = if write {
                        let update: Update = serde_json::from_value(params)
                            .map_err(|e| invalid_argument(e.to_string()))?;
                        write_settings(profile.for_write().await?, &fallback, |s| {
                            update.apply(s, legacy)
                        })
                        .await?
                    } else {
                        read_settings(profile.store(), &fallback).await?
                    };
                    let mut commands = settings.extra.remove(KEY).unwrap_or_else(|| json!([]));
                    if legacy && let Some(list) = commands.as_array_mut() {
                        crate::quick_commands::project_legacy(list);
                    }
                    Ok(json!({"terminalQuickCommands": commands}))
                })
            }),
        );
    }
    let profile = deps.profile.clone();
    let fallback = deps.settings_fallback.clone();
    router.insert(
        "settings.get",
        Arc::new(move |_params, _caller| {
            let profile = profile.clone();
            let fallback = fallback.clone();
            Box::pin(async move {
                let mut settings = read_settings(profile.store(), &fallback).await?;
                settings.extra.remove(KEY);
                serde_json::to_value(SettingsGetResult { settings })
                    .map_err(|e| runtime_error(e.to_string()))
            })
        }),
    );

    let profile = deps.profile.clone();
    let fallback = deps.settings_fallback.clone();
    router.insert(
        "settings.update",
        Arc::new(move |params, _caller| {
            let profile = profile.clone();
            let fallback = fallback.clone();
            Box::pin(async move {
                let patch = params
                    .as_object()
                    .ok_or_else(|| invalid_argument("settings.update expects an object"))?;
                let mut settings =
                    write_settings(profile.for_write().await?, &fallback, |current| {
                        if patch.contains_key(KEY) {
                            return Err(invalid_argument(
                                "Use settings.updateTerminalQuickCommands",
                            ));
                        }
                        let mut obj = serde_json::to_value(&*current)
                            .map_err(|e| runtime_error(e.to_string()))?;
                        merge_object(
                            obj.as_object_mut()
                                .ok_or_else(|| runtime_error("Invalid settings"))?,
                            patch,
                        );
                        *current = serde_json::from_value(obj)
                            .map_err(|e| invalid_argument(e.to_string()))?;
                        Ok(())
                    })
                    .await?;
                settings.extra.remove(KEY);
                serde_json::to_value(SettingsGetResult { settings })
                    .map_err(|e| runtime_error(e.to_string()))
            })
        }),
    );

    let profile = deps.profile.clone();
    let ui_fallback = deps.ui_fallback.clone();
    router.insert(
        "ui.get",
        Arc::new(move |_params, _caller| {
            let profile = profile.clone();
            let ui_fallback = ui_fallback.clone();
            Box::pin(async move {
                let ui = read_ui(profile.store(), &ui_fallback).await?;
                Ok(json!({ "ui": ui }))
            })
        }),
    );

    let profile = deps.profile.clone();
    let ui_fallback = deps.ui_fallback.clone();
    router.insert(
        "ui.set",
        Arc::new(move |params, caller| {
            let profile = profile.clone();
            let ui_fallback = ui_fallback.clone();
            Box::pin(async move {
                let patch = params
                    .as_object()
                    .ok_or_else(|| invalid_argument("ui.set expects an object"))?;
                if patch.contains_key("trustedOrcaHooks")
                    && !matches!(caller, orca_rpc::Caller::Desktop)
                {
                    return Err(crate::error::forbidden(
                        "Only the desktop can change hook trust.",
                    ));
                }
                let ui = write_ui(profile.for_write().await?, &ui_fallback, patch).await?;
                Ok(json!({ "ui": ui }))
            })
        }),
    );
}
