//! Settings (`settings.get`, `settings.update`) and client UI stubs (`ui.get`, `ui.set`).

use std::sync::{Arc, RwLock};

use orca_core::models::settings::{SettingsGetResult, SettingsSnapshot};
use orca_db::Db;
use orca_rpc::RpcError;
use rusqlite::OptionalExtension;
use serde_json::{Map, Value};

use crate::error::{from_db_error, invalid_argument, not_implemented, runtime_error};
use crate::{Deps, MethodRouter};

const SETTINGS_DDL: &str = "\
CREATE TABLE IF NOT EXISTS orca_methods_settings (
    id INTEGER PRIMARY KEY CHECK (id = 1),
    payload TEXT NOT NULL
)";

async fn read_settings(
    db: Option<&Db>,
    fallback: &Arc<RwLock<SettingsSnapshot>>,
) -> Result<SettingsSnapshot, RpcError> {
    if let Some(db) = db {
        let raw: Option<String> = db
            .read(|conn| {
                // Table may not exist yet before the first write on a fresh database.
                let exists: i64 = conn.query_row(
                    "SELECT COUNT(*) FROM sqlite_master WHERE type = 'table' AND name = 'orca_methods_settings'",
                    [],
                    |row| row.get(0),
                )?;
                if exists == 0 {
                    return Ok(None);
                }
                Ok(conn
                    .query_row(
                        "SELECT payload FROM orca_methods_settings WHERE id = 1",
                        [],
                        |row| row.get(0),
                    )
                    .optional()?)
            })
            .await
            .map_err(from_db_error)?;
        if let Some(json_text) = raw {
            return serde_json::from_str(&json_text)
                .map_err(|e| runtime_error(format!("Invalid persisted settings JSON: {e}")));
        }
        return Ok(SettingsSnapshot::default());
    }
    Ok(fallback.read().map(|g| g.clone()).unwrap_or_default())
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

async fn write_settings(
    db: Option<&Db>,
    fallback: &Arc<RwLock<SettingsSnapshot>>,
    patch: &Map<String, Value>,
) -> Result<SettingsSnapshot, RpcError> {
    let current = read_settings(db, fallback).await?;
    let mut obj = match serde_json::to_value(current).map_err(|e| runtime_error(e.to_string()))? {
        Value::Object(m) => m,
        _ => Map::new(),
    };
    merge_object(&mut obj, patch);
    let updated: SettingsSnapshot =
        serde_json::from_value(Value::Object(obj)).map_err(|e| invalid_argument(e.to_string()))?;

    if let Some(db) = db {
        let payload = serde_json::to_string(&updated).map_err(|e| runtime_error(e.to_string()))?;
        db.write(move |conn| {
            conn.execute_batch(SETTINGS_DDL)?;
            conn.execute(
                "INSERT INTO orca_methods_settings (id, payload) VALUES (1, ?1) \
                 ON CONFLICT(id) DO UPDATE SET payload = excluded.payload",
                [payload],
            )?;
            Ok(())
        })
        .await
        .map_err(from_db_error)?;
    } else if let Ok(mut guard) = fallback.write() {
        *guard = updated.clone();
    }
    Ok(updated)
}

pub fn register(router: &mut MethodRouter, deps: &Deps) {
    let db = deps.db.clone();
    let fallback = deps.settings_fallback.clone();
    router.insert(
        "settings.get",
        Arc::new(move |_params, _caller| {
            let db = db.clone();
            let fallback = fallback.clone();
            Box::pin(async move {
                let settings = read_settings(db.as_ref(), &fallback).await?;
                serde_json::to_value(SettingsGetResult { settings })
                    .map_err(|e| runtime_error(e.to_string()))
            })
        }),
    );

    let db = deps.db.clone();
    let fallback = deps.settings_fallback.clone();
    router.insert(
        "settings.update",
        Arc::new(move |params, _caller| {
            let db = db.clone();
            let fallback = fallback.clone();
            Box::pin(async move {
                let patch = params
                    .as_object()
                    .ok_or_else(|| invalid_argument("settings.update expects an object"))?;
                let settings = write_settings(db.as_ref(), &fallback, patch).await?;
                serde_json::to_value(SettingsGetResult { settings })
                    .map_err(|e| runtime_error(e.to_string()))
            })
        }),
    );

    // TODO(T07): back ui.get/ui.set with profile-state document store once T07 lands.
    router.insert(
        "ui.get",
        Arc::new(|_params, _caller| Box::pin(async { Err(not_implemented("ui.get", "T07")) })),
    );
    router.insert(
        "ui.set",
        Arc::new(|_params, _caller| Box::pin(async { Err(not_implemented("ui.set", "T07")) })),
    );
}
