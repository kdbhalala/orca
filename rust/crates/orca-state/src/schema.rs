//! Exact SQLite schema, validation, and migrations for `profile-state.db`.
//!
//! Matches `rust/spec/storage/profile-state.sql`, `STORAGE.md` section 4.1, and
//! `src/main/persistence/profile-state/database/profile-state-database*.ts`.
//!
//! IMPORTANT: `profile-state.db` intentionally has NO `schema_meta` write-floor table so
//! existing Electron Orca v3 builds can continue to open databases written by Rust.

use std::collections::{BTreeMap, BTreeSet};

use rusqlite::{Connection, OptionalExtension, Transaction, TransactionBehavior};
use serde_json::Value;
use sha2::{Digest, Sha256};

use crate::error::{Error, MAX_SAFE_JS_INTEGER, Result};

pub const PROFILE_STATE_DATABASE_SCHEMA_VERSION: i64 = 3;
pub const PROFILE_STATE_DOCUMENT_VERSION: i64 = 1;
pub const PROFILE_STATE_BUSY_TIMEOUT_MS: u64 = 5_000;
pub const PROFILE_STATE_JOURNAL_SIZE_LIMIT_BYTES: u64 = 8 * 1024 * 1024;

pub const META_PROFILE_ID: &str = "profile_id";
pub const META_REVISION: &str = "revision";
pub const META_LEGACY_JSON_ACCEPTANCE: &str = "legacy_json_acceptance";

pub const TABLE_META: &str = "profile_state_meta";
pub const TABLE_DOCUMENTS: &str = "profile_state_documents";
pub const TABLE_AUTOMATION_RUNS_META: &str = "profile_state_automation_runs_meta";
pub const TABLE_AUTOMATION_RUNS: &str = "profile_state_automation_runs";
pub const TABLE_DOCUMENT_PARTS_META: &str = "profile_state_document_parts_meta";
pub const TABLE_DOCUMENT_PARTS: &str = "profile_state_document_parts";

pub const AUTOMATION_RUNS_DOMAIN: &str = "automationRuns";
pub const AUTOMATION_RUNS_DOCUMENT: &str = "document";
pub const AUTOMATION_RUNS_ABSENT: &str = "absent";
pub const AUTOMATION_RUNS_NULL: &str = "null";
pub const AUTOMATION_RUNS_ARRAY: &str = "array";

pub const CREATE_CORE_TABLES_SQL: &str = "
CREATE TABLE IF NOT EXISTS profile_state_meta (
    key TEXT PRIMARY KEY NOT NULL, value TEXT NOT NULL
  );
CREATE TABLE IF NOT EXISTS profile_state_documents (
    domain TEXT PRIMARY KEY NOT NULL, payload TEXT NOT NULL,
    domain_version INTEGER NOT NULL, revision INTEGER NOT NULL,
    updated_at INTEGER NOT NULL, content_hash TEXT NOT NULL
  );
CREATE TABLE IF NOT EXISTS profile_state_automation_runs_meta (
    domain TEXT PRIMARY KEY NOT NULL,
    presence TEXT NOT NULL,
    domain_version INTEGER NOT NULL,
    revision INTEGER NOT NULL,
    updated_at INTEGER NOT NULL,
    content_hash TEXT NOT NULL
  );
CREATE TABLE IF NOT EXISTS profile_state_automation_runs (
    run_id TEXT PRIMARY KEY NOT NULL,
    ordinal INTEGER NOT NULL,
    payload TEXT NOT NULL,
    content_hash TEXT NOT NULL,
    revision INTEGER NOT NULL,
    updated_at INTEGER NOT NULL
  );";

/// Additive split-domain tables and ordinal indexes older v3 builds ignore (no version bump).
pub const CREATE_DOCUMENT_PARTS_TABLES_SQL: &str = "
CREATE TABLE IF NOT EXISTS profile_state_document_parts_meta (
    domain TEXT PRIMARY KEY NOT NULL,
    domain_version INTEGER NOT NULL,
    revision INTEGER NOT NULL,
    updated_at INTEGER NOT NULL,
    content_hash TEXT NOT NULL,
    legacy_revision INTEGER
  );
CREATE TABLE IF NOT EXISTS profile_state_document_parts (
    domain TEXT NOT NULL,
    part_key TEXT NOT NULL,
    ordinal INTEGER NOT NULL,
    payload TEXT NOT NULL,
    content_hash TEXT NOT NULL,
    PRIMARY KEY (domain, part_key)
  );
CREATE INDEX IF NOT EXISTS idx_profile_state_document_parts_domain_ordinal
    ON profile_state_document_parts (domain, ordinal);
CREATE INDEX IF NOT EXISTS idx_profile_state_automation_runs_ordinal
    ON profile_state_automation_runs (ordinal);";

pub fn sha256_hex(input: &str) -> String {
    let mut hasher = Sha256::new();
    hasher.update(input.as_bytes());
    let digest = hasher.finalize();
    bytes_to_hex(&digest)
}

/// Compact JSON with object keys sorted by UTF-16 code units, matching Electron's
/// `serializeOrcadMigrationValue` regardless of `serde_json/preserve_order`.
pub fn canonical_json(value: &Value) -> Result<String> {
    let mut out = String::new();
    write_canonical_json(value, &mut out)?;
    Ok(out)
}

fn write_canonical_json(value: &Value, out: &mut String) -> Result<()> {
    match value {
        Value::Null | Value::Bool(_) | Value::Number(_) | Value::String(_) => {
            out.push_str(&serde_json::to_string(value)?);
        }
        Value::Array(items) => {
            out.push('[');
            for (idx, item) in items.iter().enumerate() {
                if idx > 0 {
                    out.push(',');
                }
                write_canonical_json(item, out)?;
            }
            out.push(']');
        }
        Value::Object(map) => {
            let mut entries: Vec<(&String, &Value)> = map.iter().collect();
            entries.sort_by(|(a, _), (b, _)| a.encode_utf16().cmp(b.encode_utf16()));
            out.push('{');
            for (idx, (key, val)) in entries.into_iter().enumerate() {
                if idx > 0 {
                    out.push(',');
                }
                out.push_str(&serde_json::to_string(key)?);
                out.push(':');
                write_canonical_json(val, out)?;
            }
            out.push('}');
        }
    }
    Ok(())
}

pub fn bytes_to_hex(bytes: &[u8]) -> String {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut out = String::with_capacity(bytes.len() * 2);
    for &b in bytes {
        out.push(HEX[(b >> 4) as usize] as char);
        out.push(HEX[(b & 0x0f) as usize] as char);
    }
    out
}

pub fn is_sha256_hex(value: &str) -> bool {
    value.len() == 64
        && value
            .bytes()
            .all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
}

pub fn ensure_safe_js_integer(value: i64, min: i64) -> Result<i64> {
    if value < min || value > MAX_SAFE_JS_INTEGER {
        Err(Error::UnsafeInteger(value))
    } else {
        Ok(value)
    }
}

pub fn user_version(conn: &Connection) -> Result<i64> {
    Ok(conn.query_row("PRAGMA user_version", [], |row| row.get(0))?)
}

pub fn verify_integrity(conn: &Connection) -> Result<()> {
    let result: String = conn.query_row("PRAGMA quick_check", [], |row| row.get(0))?;
    if result != "ok" {
        return Err(Error::SchemaValidation(format!(
            "quick_check failed: {result}"
        )));
    }
    Ok(())
}

pub fn configure_writable_pragmas(conn: &Connection) -> Result<()> {
    let mode: String = conn.query_row("PRAGMA journal_mode = WAL", [], |row| row.get(0))?;
    if !mode.eq_ignore_ascii_case("wal") {
        return Err(Error::SchemaValidation(format!(
            "database does not support WAL (mode={mode})"
        )));
    }
    conn.execute_batch(&format!(
        "PRAGMA foreign_keys = ON;
         PRAGMA synchronous = FULL;
         PRAGMA checkpoint_fullfsync = ON;
         PRAGMA journal_size_limit = {PROFILE_STATE_JOURNAL_SIZE_LIMIT_BYTES};"
    ))?;
    Ok(())
}

pub fn ensure_document_parts_tables(conn: &Connection) -> Result<()> {
    conn.execute_batch(CREATE_DOCUMENT_PARTS_TABLES_SQL)?;
    Ok(())
}

pub fn has_document_parts_tables(conn: &Connection) -> Result<bool> {
    let count: i64 = conn.query_row(
        "SELECT COUNT(*) FROM sqlite_master WHERE type = 'table' AND name IN (?1, ?2)",
        [TABLE_DOCUMENT_PARTS, TABLE_DOCUMENT_PARTS_META],
        |row| row.get(0),
    )?;
    Ok(count == 2)
}

fn table_names(conn: &Connection) -> Result<BTreeSet<String>> {
    let mut stmt = conn.prepare("SELECT name FROM sqlite_master WHERE type = 'table'")?;
    let rows = stmt.query_map([], |row| row.get::<_, String>(0))?;
    let mut names = BTreeSet::new();
    for row in rows {
        names.insert(row?);
    }
    Ok(names)
}

pub fn verify_empty_schema(conn: &Connection) -> Result<()> {
    if !table_names(conn)?.is_empty() {
        return Err(Error::SchemaValidation(
            "unexpected tables in version-0 database".into(),
        ));
    }
    Ok(())
}

struct ExpectedColumn {
    name: &'static str,
    col_type: &'static str,
    not_null: bool,
    primary_key: bool,
}

#[derive(Debug)]
struct ActualColumn {
    col_type: String,
    not_null: bool,
    primary_key: bool,
}

fn verify_columns(conn: &Connection, table: &str, expected: &[ExpectedColumn]) -> Result<()> {
    let pragma = format!("PRAGMA table_info({table})");
    let mut stmt = conn.prepare(&pragma)?;
    let rows = stmt.query_map([], |row| {
        Ok((
            row.get::<_, String>(1)?,
            ActualColumn {
                col_type: row.get::<_, String>(2)?.to_ascii_uppercase(),
                not_null: row.get::<_, i64>(3)? == 1,
                primary_key: row.get::<_, i64>(5)? == 1,
            },
        ))
    })?;
    let mut actual_map = BTreeMap::new();
    for row in rows {
        let (name, col) = row?;
        actual_map.insert(name, col);
    }
    for exp in expected {
        let Some(actual) = actual_map.get(exp.name) else {
            return Err(Error::SchemaValidation(format!(
                "missing column {table}.{}",
                exp.name
            )));
        };
        if actual.col_type != exp.col_type
            || actual.not_null != exp.not_null
            || actual.primary_key != exp.primary_key
        {
            return Err(Error::SchemaValidation(format!(
                "incompatible column {table}.{}: expected ({}, nn={}, pk={}), got ({}, nn={}, pk={})",
                exp.name,
                exp.col_type,
                exp.not_null,
                exp.primary_key,
                actual.col_type,
                actual.not_null,
                actual.primary_key
            )));
        }
    }
    Ok(())
}

pub fn verify_profile_state_schema(
    conn: &Connection,
    profile_id: &str,
    schema_version: i64,
) -> Result<()> {
    let tables = table_names(conn)?;
    let required_ok = tables.contains(TABLE_META)
        && tables.contains(TABLE_DOCUMENTS)
        && (schema_version < 2
            || (tables.contains(TABLE_AUTOMATION_RUNS_META)
                && tables.contains(TABLE_AUTOMATION_RUNS)));
    if !required_ok {
        return Err(Error::SchemaValidation(
            "profile state database schema is incomplete".into(),
        ));
    }

    verify_columns(
        conn,
        TABLE_META,
        &[
            ExpectedColumn {
                name: "key",
                col_type: "TEXT",
                not_null: true,
                primary_key: true,
            },
            ExpectedColumn {
                name: "value",
                col_type: "TEXT",
                not_null: true,
                primary_key: false,
            },
        ],
    )?;
    verify_columns(
        conn,
        TABLE_DOCUMENTS,
        &[
            ExpectedColumn {
                name: "domain",
                col_type: "TEXT",
                not_null: true,
                primary_key: true,
            },
            ExpectedColumn {
                name: "payload",
                col_type: "TEXT",
                not_null: true,
                primary_key: false,
            },
            ExpectedColumn {
                name: "domain_version",
                col_type: "INTEGER",
                not_null: true,
                primary_key: false,
            },
            ExpectedColumn {
                name: "revision",
                col_type: "INTEGER",
                not_null: true,
                primary_key: false,
            },
            ExpectedColumn {
                name: "updated_at",
                col_type: "INTEGER",
                not_null: true,
                primary_key: false,
            },
            ExpectedColumn {
                name: "content_hash",
                col_type: "TEXT",
                not_null: true,
                primary_key: false,
            },
        ],
    )?;
    if schema_version >= 2 {
        verify_columns(
            conn,
            TABLE_AUTOMATION_RUNS_META,
            &[
                ExpectedColumn {
                    name: "domain",
                    col_type: "TEXT",
                    not_null: true,
                    primary_key: true,
                },
                ExpectedColumn {
                    name: "presence",
                    col_type: "TEXT",
                    not_null: true,
                    primary_key: false,
                },
                ExpectedColumn {
                    name: "domain_version",
                    col_type: "INTEGER",
                    not_null: true,
                    primary_key: false,
                },
                ExpectedColumn {
                    name: "revision",
                    col_type: "INTEGER",
                    not_null: true,
                    primary_key: false,
                },
                ExpectedColumn {
                    name: "updated_at",
                    col_type: "INTEGER",
                    not_null: true,
                    primary_key: false,
                },
                ExpectedColumn {
                    name: "content_hash",
                    col_type: "TEXT",
                    not_null: true,
                    primary_key: false,
                },
            ],
        )?;
        verify_columns(
            conn,
            TABLE_AUTOMATION_RUNS,
            &[
                ExpectedColumn {
                    name: "run_id",
                    col_type: "TEXT",
                    not_null: true,
                    primary_key: true,
                },
                ExpectedColumn {
                    name: "ordinal",
                    col_type: "INTEGER",
                    not_null: true,
                    primary_key: false,
                },
                ExpectedColumn {
                    name: "payload",
                    col_type: "TEXT",
                    not_null: true,
                    primary_key: false,
                },
                ExpectedColumn {
                    name: "content_hash",
                    col_type: "TEXT",
                    not_null: true,
                    primary_key: false,
                },
                ExpectedColumn {
                    name: "revision",
                    col_type: "INTEGER",
                    not_null: true,
                    primary_key: false,
                },
                ExpectedColumn {
                    name: "updated_at",
                    col_type: "INTEGER",
                    not_null: true,
                    primary_key: false,
                },
            ],
        )?;
    }

    let stored: Option<String> = conn
        .query_row(
            "SELECT value FROM profile_state_meta WHERE key = ?1",
            [META_PROFILE_ID],
            |row| row.get(0),
        )
        .optional()?;
    match stored {
        None => Err(Error::SchemaValidation(
            "profile state database is missing its profile identity".into(),
        )),
        Some(found) if found != profile_id => Err(Error::IdentityMismatch {
            expected: profile_id.to_owned(),
            found,
        }),
        Some(_) => Ok(()),
    }
}

pub fn read_revision(conn: &Connection) -> Result<i64> {
    let raw: Option<String> = conn
        .query_row(
            "SELECT value FROM profile_state_meta WHERE key = ?1",
            [META_REVISION],
            |row| row.get(0),
        )
        .optional()?;
    match raw {
        None => Ok(0),
        Some(s) => {
            let parsed = s
                .parse::<i64>()
                .map_err(|_| Error::corrupt(None, format!("invalid profile revision: {s}")))?;
            ensure_safe_js_integer(parsed, 0)
        }
    }
}

/// Migrates a v0, v1, or v2 database to v3 inside one `BEGIN IMMEDIATE` transaction.
/// Matches `migrateProfileStateSchema` in `profile-state-database.ts`.
pub fn migrate_profile_state_schema(
    conn: &mut Connection,
    stored_version: i64,
    profile_id: &str,
) -> Result<()> {
    if stored_version >= PROFILE_STATE_DATABASE_SCHEMA_VERSION {
        return Ok(());
    }
    if stored_version == 0 {
        // Must run before any table exists so incremental_vacuum works.
        let _ = conn.execute_batch("PRAGMA auto_vacuum = INCREMENTAL");
    }
    let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
    tx.execute_batch(CREATE_CORE_TABLES_SQL)?;
    tx.execute(
        "INSERT OR IGNORE INTO profile_state_meta (key, value) VALUES (?1, ?2)",
        [META_PROFILE_ID, profile_id],
    )?;
    migrate_automation_runs_storage(&tx, stored_version)?;
    verify_profile_state_schema(&tx, profile_id, PROFILE_STATE_DATABASE_SCHEMA_VERSION)?;
    tx.execute_batch(&format!(
        "PRAGMA user_version = {PROFILE_STATE_DATABASE_SCHEMA_VERSION}"
    ))?;
    tx.commit()?;
    Ok(())
}

fn migrate_automation_runs_storage(tx: &Transaction<'_>, stored_version: i64) -> Result<()> {
    if stored_version < 2 {
        tx.execute(
            "INSERT INTO profile_state_automation_runs_meta
             (domain, presence, domain_version, revision, updated_at, content_hash)
             VALUES (?1, ?2, 1, 0, 0, '')
             ON CONFLICT(domain) DO UPDATE SET presence = excluded.presence,
               domain_version = 1, revision = 0, updated_at = 0, content_hash = ''",
            [AUTOMATION_RUNS_DOMAIN, AUTOMATION_RUNS_DOCUMENT],
        )?;
    } else {
        let meta_exists: Option<String> = tx
            .query_row(
                "SELECT domain FROM profile_state_automation_runs_meta WHERE domain = ?1",
                [AUTOMATION_RUNS_DOMAIN],
                |row| row.get(0),
            )
            .optional()?;
        if meta_exists.is_none() {
            let revision = read_revision(tx)?;
            let has_doc: Option<i64> = tx
                .query_row("SELECT 1 FROM profile_state_documents LIMIT 1", [], |r| {
                    r.get(0)
                })
                .optional()?;
            let has_run: Option<i64> = tx
                .query_row(
                    "SELECT 1 FROM profile_state_automation_runs LIMIT 1",
                    [],
                    |r| r.get(0),
                )
                .optional()?;
            if revision != 0 || has_doc.is_some() || has_run.is_some() {
                return Err(Error::corrupt(
                    Some(AUTOMATION_RUNS_DOMAIN.to_owned()),
                    "schema 2 automationRuns storage is ambiguous",
                ));
            }
            tx.execute(
                "INSERT INTO profile_state_automation_runs_meta
                 (domain, presence, domain_version, revision, updated_at, content_hash)
                 VALUES (?1, ?2, 1, 0, 0, '')",
                [AUTOMATION_RUNS_DOMAIN, AUTOMATION_RUNS_DOCUMENT],
            )?;
        }
    }

    let revision = read_revision(tx)?;
    {
        let mut stmt = tx.prepare(
            "SELECT domain, payload, domain_version, revision, updated_at, content_hash
             FROM profile_state_documents",
        )?;
        let rows = stmt.query_map([], |row| {
            Ok((
                row.get::<_, String>(0)?,
                row.get::<_, String>(1)?,
                row.get::<_, i64>(2)?,
                row.get::<_, i64>(3)?,
                row.get::<_, i64>(4)?,
                row.get::<_, String>(5)?,
            ))
        })?;
        for row in rows {
            let (domain, payload, dom_ver, doc_rev, updated_at, hash) = row?;
            validate_document_row(&domain, &payload, dom_ver, doc_rev, updated_at, &hash, true)?;
            if doc_rev > revision {
                return Err(Error::corrupt(
                    Some(domain),
                    format!("document revision {doc_rev} exceeds profile revision {revision}"),
                ));
            }
        }
    }

    let presence: String = tx.query_row(
        "SELECT presence FROM profile_state_automation_runs_meta WHERE domain = ?1",
        [AUTOMATION_RUNS_DOMAIN],
        |row| row.get(0),
    )?;
    if presence != AUTOMATION_RUNS_DOCUMENT {
        let null_hash = sha256_hex("null");
        tx.execute(
            "UPDATE profile_state_documents SET payload = 'null', content_hash = ?1
             WHERE domain = ?2 AND payload <> 'null'",
            [null_hash.as_str(), AUTOMATION_RUNS_DOMAIN],
        )?;
    }
    Ok(())
}

pub(crate) fn validate_document_row(
    domain: &str,
    payload: &str,
    domain_version: i64,
    revision: i64,
    updated_at: i64,
    content_hash: &str,
    validate_json: bool,
) -> Result<()> {
    ensure_safe_js_integer(domain_version, 1)?;
    ensure_safe_js_integer(revision, 1)?;
    ensure_safe_js_integer(updated_at, 0)?;
    if !is_sha256_hex(content_hash) {
        return Err(Error::corrupt(
            Some(domain.to_owned()),
            "invalid content hash format",
        ));
    }
    if sha256_hex(payload) != content_hash {
        return Err(Error::corrupt(
            Some(domain.to_owned()),
            "document content hash mismatch",
        ));
    }
    if validate_json {
        serde_json::from_str::<serde::de::IgnoredAny>(payload).map_err(|err| {
            Error::corrupt(Some(domain.to_owned()), format!("invalid json: {err}"))
        })?;
    }
    Ok(())
}
