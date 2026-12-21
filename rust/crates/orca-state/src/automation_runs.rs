//! Normalized `automationRuns` projection storage matching
//! `src/main/persistence/profile-state/automation-runs/`.

use std::collections::HashSet;

use rusqlite::{Connection, OptionalExtension, Transaction, params};
use serde_json::Value;
use sha2::{Digest, Sha256};

use crate::documents::DocumentRecord;
use crate::error::{Error, Result};
use crate::schema::{
    AUTOMATION_RUNS_ABSENT, AUTOMATION_RUNS_ARRAY, AUTOMATION_RUNS_DOCUMENT,
    AUTOMATION_RUNS_DOMAIN, AUTOMATION_RUNS_NULL, TABLE_AUTOMATION_RUNS,
    TABLE_AUTOMATION_RUNS_META, bytes_to_hex, ensure_safe_js_integer, is_sha256_hex, sha256_hex,
};

#[derive(Debug)]
pub(crate) struct AutomationRunsMeta {
    pub presence: String,
    pub domain_version: i64,
    pub revision: i64,
    pub updated_at: i64,
    pub content_hash: String,
}

pub(crate) fn read_automation_runs_meta(
    conn: &Connection,
    profile_rev: i64,
) -> Result<AutomationRunsMeta> {
    let row = conn
        .query_row(
            "SELECT domain, presence, domain_version, revision, updated_at, content_hash
             FROM profile_state_automation_runs_meta WHERE domain = ?1",
            [AUTOMATION_RUNS_DOMAIN],
            |row| {
                Ok((
                    row.get::<_, String>(0)?,
                    row.get::<_, String>(1)?,
                    row.get::<_, i64>(2)?,
                    row.get::<_, i64>(3)?,
                    row.get::<_, i64>(4)?,
                    row.get::<_, String>(5)?,
                ))
            },
        )
        .optional()?
        .ok_or_else(|| {
            Error::corrupt(
                Some(AUTOMATION_RUNS_DOMAIN.to_owned()),
                "missing automationRuns metadata row",
            )
        })?;
    let (_, presence, domain_version, revision, updated_at, content_hash) = row;
    let min_rev = if presence == AUTOMATION_RUNS_DOCUMENT {
        0
    } else {
        1
    };
    ensure_safe_js_integer(domain_version, 1)?;
    ensure_safe_js_integer(revision, min_rev)?;
    ensure_safe_js_integer(updated_at, 0)?;
    if revision > profile_rev {
        return Err(Error::corrupt(
            Some(AUTOMATION_RUNS_DOMAIN.to_owned()),
            "automationRuns revision exceeds profile revision",
        ));
    }
    match presence.as_str() {
        AUTOMATION_RUNS_DOCUMENT | AUTOMATION_RUNS_ABSENT if !content_hash.is_empty() => {
            return Err(Error::corrupt(
                Some(AUTOMATION_RUNS_DOMAIN.to_owned()),
                "expected empty content_hash for absent/document automationRuns",
            ));
        }
        AUTOMATION_RUNS_NULL | AUTOMATION_RUNS_ARRAY if !is_sha256_hex(&content_hash) => {
            return Err(Error::corrupt(
                Some(AUTOMATION_RUNS_DOMAIN.to_owned()),
                "invalid automationRuns content_hash",
            ));
        }
        AUTOMATION_RUNS_DOCUMENT
        | AUTOMATION_RUNS_ABSENT
        | AUTOMATION_RUNS_NULL
        | AUTOMATION_RUNS_ARRAY => {}
        _ => {
            return Err(Error::corrupt(
                Some(AUTOMATION_RUNS_DOMAIN.to_owned()),
                format!("unknown automationRuns presence: {presence}"),
            ));
        }
    }
    Ok(AutomationRunsMeta {
        presence,
        domain_version,
        revision,
        updated_at,
        content_hash,
    })
}

pub(crate) fn read_automation_runs_document(
    conn: &Connection,
    profile_rev: i64,
) -> Result<Option<Option<DocumentRecord>>> {
    let meta = read_automation_runs_meta(conn, profile_rev)?;
    match meta.presence.as_str() {
        AUTOMATION_RUNS_DOCUMENT => Ok(None),
        AUTOMATION_RUNS_ABSENT => Ok(Some(None)),
        AUTOMATION_RUNS_NULL => {
            if meta.content_hash != sha256_hex("null") {
                return Err(Error::corrupt(
                    Some(AUTOMATION_RUNS_DOMAIN.to_owned()),
                    "automationRuns null hash mismatch",
                ));
            }
            Ok(Some(Some(DocumentRecord {
                domain: AUTOMATION_RUNS_DOMAIN.to_owned(),
                payload: "null".to_owned(),
                domain_version: meta.domain_version,
                revision: meta.revision,
                updated_at: meta.updated_at,
                content_hash: meta.content_hash,
            })))
        }
        AUTOMATION_RUNS_ARRAY => {
            let mut stmt = conn.prepare(
                "SELECT run_id, ordinal, payload, content_hash, revision, updated_at
                 FROM profile_state_automation_runs ORDER BY ordinal",
            )?;
            let rows = stmt.query_map([], |row| {
                Ok((
                    row.get::<_, String>(0)?,
                    row.get::<_, i64>(1)?,
                    row.get::<_, String>(2)?,
                    row.get::<_, String>(3)?,
                    row.get::<_, i64>(4)?,
                    row.get::<_, i64>(5)?,
                ))
            })?;
            let mut payloads = Vec::new();
            let mut hasher = Sha256::new();
            hasher.update(b"[");
            let mut seen = HashSet::new();
            for (idx, row) in rows.enumerate() {
                let (run_id, ordinal, payload, content_hash, rev, updated_at) = row?;
                if ordinal != idx as i64 || !seen.insert(run_id) {
                    return Err(Error::corrupt(
                        Some(AUTOMATION_RUNS_DOMAIN.to_owned()),
                        "automationRuns ordering is corrupt",
                    ));
                }
                if rev > meta.revision || (rev == meta.revision && updated_at != meta.updated_at) {
                    return Err(Error::corrupt(
                        Some(AUTOMATION_RUNS_DOMAIN.to_owned()),
                        "automationRuns row metadata mismatch",
                    ));
                }
                if sha256_hex(&payload) != content_hash {
                    return Err(Error::corrupt(
                        Some(AUTOMATION_RUNS_DOMAIN.to_owned()),
                        "automationRuns row hash mismatch",
                    ));
                }
                if idx > 0 {
                    hasher.update(b",");
                }
                hasher.update(payload.as_bytes());
                payloads.push(payload);
            }
            hasher.update(b"]");
            let agg_hash = bytes_to_hex(&hasher.finalize());
            if agg_hash != meta.content_hash {
                return Err(Error::corrupt(
                    Some(AUTOMATION_RUNS_DOMAIN.to_owned()),
                    "automationRuns aggregate hash mismatch",
                ));
            }
            Ok(Some(Some(DocumentRecord {
                domain: AUTOMATION_RUNS_DOMAIN.to_owned(),
                payload: format!("[{}]", payloads.join(",")),
                domain_version: meta.domain_version,
                revision: meta.revision,
                updated_at: meta.updated_at,
                content_hash: meta.content_hash,
            })))
        }
        _ => Ok(None),
    }
}

pub(crate) fn clear_automation_runs(tx: &Transaction<'_>) -> Result<()> {
    tx.execute(&format!("DELETE FROM {TABLE_AUTOMATION_RUNS}"), [])?;
    tx.execute(
        &format!(
            "INSERT INTO {TABLE_AUTOMATION_RUNS_META}
             (domain, presence, domain_version, revision, updated_at, content_hash)
             VALUES (?1, ?2, 1, 0, 0, '')
             ON CONFLICT(domain) DO UPDATE SET
               presence = excluded.presence,
               domain_version = 1,
               revision = 0,
               updated_at = 0,
               content_hash = ''"
        ),
        [AUTOMATION_RUNS_DOMAIN, AUTOMATION_RUNS_DOCUMENT],
    )?;
    Ok(())
}

/// Applies normalized `automationRuns` replacement; returns `Ok(None)` if not normalizable.
pub(crate) fn try_write_automation_runs(
    tx: &Transaction<'_>,
    value: Option<&Value>,
    domain_version: i64,
    next_rev: i64,
    updated_at: i64,
) -> Result<Option<String>> {
    match value {
        None => {
            tx.execute(&format!("DELETE FROM {TABLE_AUTOMATION_RUNS}"), [])?;
            tx.execute(
                &format!(
                    "INSERT INTO {TABLE_AUTOMATION_RUNS_META}
                     (domain, presence, domain_version, revision, updated_at, content_hash)
                     VALUES (?1, ?2, ?3, ?4, ?5, '')
                     ON CONFLICT(domain) DO UPDATE SET
                       presence = excluded.presence, domain_version = excluded.domain_version,
                       revision = excluded.revision, updated_at = excluded.updated_at,
                       content_hash = excluded.content_hash"
                ),
                params![
                    AUTOMATION_RUNS_DOMAIN,
                    AUTOMATION_RUNS_ABSENT,
                    domain_version,
                    next_rev,
                    updated_at
                ],
            )?;
            Ok(Some(String::new()))
        }
        Some(Value::Null) => {
            let null_hash = sha256_hex("null");
            tx.execute(&format!("DELETE FROM {TABLE_AUTOMATION_RUNS}"), [])?;
            tx.execute(
                &format!(
                    "INSERT INTO {TABLE_AUTOMATION_RUNS_META}
                     (domain, presence, domain_version, revision, updated_at, content_hash)
                     VALUES (?1, ?2, ?3, ?4, ?5, ?6)
                     ON CONFLICT(domain) DO UPDATE SET
                       presence = excluded.presence, domain_version = excluded.domain_version,
                       revision = excluded.revision, updated_at = excluded.updated_at,
                       content_hash = excluded.content_hash"
                ),
                params![
                    AUTOMATION_RUNS_DOMAIN,
                    AUTOMATION_RUNS_NULL,
                    domain_version,
                    next_rev,
                    updated_at,
                    null_hash
                ],
            )?;
            tx.execute(
                "UPDATE profile_state_documents SET payload = 'null', content_hash = ?1
                 WHERE domain = ?2 AND payload <> 'null'",
                params![null_hash, AUTOMATION_RUNS_DOMAIN],
            )?;
            Ok(Some(null_hash))
        }
        Some(Value::Array(items)) => {
            let mut seen = HashSet::with_capacity(items.len());
            let mut runs = Vec::with_capacity(items.len());
            let mut hasher = Sha256::new();
            hasher.update(b"[");
            for (idx, item) in items.iter().enumerate() {
                let Some(id) = item
                    .as_object()
                    .and_then(|o| o.get("id"))
                    .and_then(Value::as_str)
                else {
                    return Ok(None);
                };
                if !seen.insert(id.to_owned()) {
                    return Ok(None);
                }
                let run_payload = serde_json::to_string(item)?;
                if idx > 0 {
                    hasher.update(b",");
                }
                hasher.update(run_payload.as_bytes());
                let run_hash = sha256_hex(&run_payload);
                runs.push((id.to_owned(), idx as i64, run_payload, run_hash));
            }
            hasher.update(b"]");
            let agg_hash = bytes_to_hex(&hasher.finalize());

            tx.execute(&format!("DELETE FROM {TABLE_AUTOMATION_RUNS}"), [])?;
            for (id, ordinal, payload, hash) in runs {
                tx.execute(
                    &format!(
                        "INSERT INTO {TABLE_AUTOMATION_RUNS}
                         (run_id, ordinal, payload, content_hash, revision, updated_at)
                         VALUES (?1, ?2, ?3, ?4, ?5, ?6)"
                    ),
                    params![id, ordinal, payload, hash, next_rev, updated_at],
                )?;
            }
            tx.execute(
                &format!(
                    "INSERT INTO {TABLE_AUTOMATION_RUNS_META}
                     (domain, presence, domain_version, revision, updated_at, content_hash)
                     VALUES (?1, ?2, ?3, ?4, ?5, ?6)
                     ON CONFLICT(domain) DO UPDATE SET
                       presence = excluded.presence, domain_version = excluded.domain_version,
                       revision = excluded.revision, updated_at = excluded.updated_at,
                       content_hash = excluded.content_hash"
                ),
                params![
                    AUTOMATION_RUNS_DOMAIN,
                    AUTOMATION_RUNS_ARRAY,
                    domain_version,
                    next_rev,
                    updated_at,
                    agg_hash
                ],
            )?;
            let null_hash = sha256_hex("null");
            tx.execute(
                "UPDATE profile_state_documents SET payload = 'null', content_hash = ?1
                 WHERE domain = ?2 AND payload <> 'null'",
                params![null_hash, AUTOMATION_RUNS_DOMAIN],
            )?;
            Ok(Some(agg_hash))
        }
        Some(_) => Ok(None),
    }
}
