//! Document read/write/import engine for `profile-state.db`.
//!
//! Delegates split-domain part storage to [`crate::parts`] and normalized automation-run
//! storage to [`crate::automation_runs`].

use std::collections::{BTreeMap, HashSet};
use std::time::{SystemTime, UNIX_EPOCH};

use rusqlite::{Connection, OptionalExtension, Transaction, params};
use serde_json::Value;

use crate::automation_runs::{
    clear_automation_runs, read_automation_runs_document, read_automation_runs_meta,
    try_write_automation_runs,
};
use crate::error::{Error, Result};
use crate::parts::{
    PartWriteArgs, delete_domain_parts, is_split_domain, read_authoritative_parts_meta,
    read_split_document, write_domain_parts,
};
use crate::schema::{
    AUTOMATION_RUNS_ABSENT, AUTOMATION_RUNS_ARRAY, AUTOMATION_RUNS_DOMAIN, AUTOMATION_RUNS_NULL,
    META_REVISION, PROFILE_STATE_DOCUMENT_VERSION, TABLE_DOCUMENT_PARTS, TABLE_DOCUMENT_PARTS_META,
    TABLE_DOCUMENTS, ensure_safe_js_integer, has_document_parts_tables, read_revision, sha256_hex,
    validate_document_row,
};
use crate::types::DomainMutation;

#[derive(Debug, Clone)]
pub struct DocumentRecord {
    pub domain: String,
    pub payload: String,
    pub domain_version: i64,
    pub revision: i64,
    pub updated_at: i64,
    pub content_hash: String,
}

#[derive(Debug, Clone)]
pub struct ProfileStateRawSnapshot {
    pub revision: i64,
    pub documents: Vec<DocumentRecord>,
}

impl ProfileStateRawSnapshot {
    pub fn to_json(&self) -> String {
        let mut out = String::from("{");
        for (i, doc) in self.documents.iter().enumerate() {
            if i > 0 {
                out.push(',');
            }
            if let Ok(key) = serde_json::to_string(&doc.domain) {
                out.push_str(&key);
                out.push(':');
                out.push_str(&doc.payload);
            }
        }
        out.push('}');
        out
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WriteOutcome {
    pub changed: bool,
    pub revision: i64,
    pub changed_domains: Vec<String>,
}

pub(crate) fn now_epoch_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis()
        .min(i64::MAX as u128) as i64
}

/// Reads selected domains and the profile revision under one read transaction snapshot.
pub fn read_domains_raw(
    conn: &Connection,
    domains: &[&str],
) -> Result<(i64, BTreeMap<String, String>)> {
    conn.execute_batch("BEGIN")?;
    let outcome = (|| -> Result<(i64, BTreeMap<String, String>)> {
        let profile_rev = read_revision(conn)?;
        let mut out = BTreeMap::new();
        if domains.is_empty() {
            return Ok((profile_rev, out));
        }
        let mut want_legacy = Vec::new();
        let mut normalized_runs: Option<Option<DocumentRecord>> = None;
        for &domain in domains {
            if domain == AUTOMATION_RUNS_DOMAIN {
                let norm = read_automation_runs_document(conn, profile_rev)?;
                if norm.is_none() {
                    want_legacy.push(domain);
                }
                normalized_runs = norm;
            } else {
                want_legacy.push(domain);
            }
        }
        for domain in want_legacy {
            if let Some(doc) = read_single_document(conn, domain, profile_rev)? {
                out.insert(doc.domain, doc.payload);
            }
        }
        if let Some(Some(doc)) = normalized_runs {
            out.insert(doc.domain, doc.payload);
        }
        Ok((profile_rev, out))
    })();
    let _ = conn.execute_batch("COMMIT");
    outcome
}

fn read_single_document(
    conn: &Connection,
    domain: &str,
    profile_rev: i64,
) -> Result<Option<DocumentRecord>> {
    if is_split_domain(domain) {
        let legacy_rev: Option<i64> = conn
            .query_row(
                "SELECT revision FROM profile_state_documents WHERE domain = ?1",
                [domain],
                |row| row.get(0),
            )
            .optional()?;
        if let Some(rev) = legacy_rev
            && let Some(doc) = read_split_document(conn, domain, rev)?
        {
            if doc.revision > profile_rev {
                return Err(Error::corrupt(
                    Some(domain.to_owned()),
                    "split document revision exceeds profile revision",
                ));
            }
            return Ok(Some(doc));
        }
    }
    let row = conn
        .query_row(
            "SELECT domain, payload, domain_version, revision, updated_at, content_hash
             FROM profile_state_documents WHERE domain = ?1",
            [domain],
            |row| {
                Ok(DocumentRecord {
                    domain: row.get(0)?,
                    payload: row.get(1)?,
                    domain_version: row.get(2)?,
                    revision: row.get(3)?,
                    updated_at: row.get(4)?,
                    content_hash: row.get(5)?,
                })
            },
        )
        .optional()?;
    if let Some(ref doc) = row {
        validate_document_row(
            &doc.domain,
            &doc.payload,
            doc.domain_version,
            doc.revision,
            doc.updated_at,
            &doc.content_hash,
            true,
        )?;
        if doc.revision > profile_rev {
            return Err(Error::corrupt(
                Some(doc.domain.clone()),
                "document revision exceeds profile revision",
            ));
        }
    }
    Ok(row)
}

/// Reads all domains and revision under one read snapshot.
pub fn read_snapshot_raw(conn: &Connection) -> Result<ProfileStateRawSnapshot> {
    conn.execute_batch("BEGIN")?;
    let outcome = (|| -> Result<ProfileStateRawSnapshot> {
        let profile_rev = read_revision(conn)?;
        let normalized_runs = read_automation_runs_document(conn, profile_rev)?;
        let mut stmt =
            conn.prepare("SELECT domain, revision FROM profile_state_documents ORDER BY rowid")?;
        let domain_rows: Vec<(String, i64)> = stmt
            .query_map([], |row| Ok((row.get(0)?, row.get(1)?)))?
            .collect::<rusqlite::Result<_>>()?;
        drop(stmt);

        let mut documents = Vec::with_capacity(domain_rows.len());
        let mut runs_index: Option<usize> = None;
        for (domain, _rev) in domain_rows {
            if domain == AUTOMATION_RUNS_DOMAIN && normalized_runs.is_some() {
                runs_index = Some(documents.len());
                continue;
            }
            if let Some(doc) = read_single_document(conn, &domain, profile_rev)? {
                documents.push(doc);
            }
        }
        if let Some(Some(runs_doc)) = normalized_runs {
            let idx = runs_index.unwrap_or(documents.len()).min(documents.len());
            documents.insert(idx, runs_doc);
        }
        Ok(ProfileStateRawSnapshot {
            revision: profile_rev,
            documents,
        })
    })();
    let _ = conn.execute_batch("COMMIT");
    outcome
}

/// Atomically applies domain mutations with compare-and-swap on `expected_revision`.
pub fn write_domains_in_tx(
    tx: &Transaction<'_>,
    expected_revision: i64,
    mutations: &[DomainMutation],
) -> Result<WriteOutcome> {
    ensure_safe_js_integer(expected_revision, 0)?;
    if mutations.is_empty() {
        return Err(Error::InvalidMutation(
            "transaction requires at least one mutation".into(),
        ));
    }
    let mut seen_domains = HashSet::with_capacity(mutations.len());
    for m in mutations {
        if m.domain.is_empty() {
            return Err(Error::InvalidMutation("domain name cannot be empty".into()));
        }
        if !seen_domains.insert(m.domain.as_str()) {
            return Err(Error::InvalidMutation(format!(
                "duplicate domain in transaction: {}",
                m.domain
            )));
        }
        if let Some(ver) = m.domain_version {
            ensure_safe_js_integer(ver, 1)?;
        }
    }

    let actual_rev = read_revision(tx)?;
    if actual_rev != expected_revision {
        return Err(Error::RevisionConflict {
            expected: expected_revision,
            actual: actual_rev,
        });
    }

    struct Prepared<'a> {
        mutation: &'a DomainMutation,
        payload_hash: Option<String>,
        parsed: Option<Value>,
        domain_version: i64,
        parts_legacy_rev: Option<i64>,
    }

    let mut updates = Vec::new();
    for mutation in mutations {
        let domain_version = mutation
            .domain_version
            .unwrap_or(PROFILE_STATE_DOCUMENT_VERSION);
        let (payload_hash, parsed) = match &mutation.payload {
            None => (None, None),
            Some(pl) => {
                let val: Value = serde_json::from_str(pl)?;
                (Some(sha256_hex(pl)), Some(val))
            }
        };

        let mut parts_legacy_rev = None;
        if is_split_domain(&mutation.domain) {
            let legacy_rev: Option<i64> = tx
                .query_row(
                    "SELECT revision FROM profile_state_documents WHERE domain = ?1",
                    [mutation.domain.as_str()],
                    |row| row.get(0),
                )
                .optional()?;
            if let Some(lr) = legacy_rev
                && let Some(meta) = read_authoritative_parts_meta(tx, &mutation.domain, lr)?
            {
                if payload_hash.as_deref() == Some(meta.content_hash.as_str()) {
                    continue;
                }
                parts_legacy_rev = Some(lr);
            }
        }

        if parts_legacy_rev.is_none() {
            if mutation.domain == AUTOMATION_RUNS_DOMAIN
                && let Ok(meta) = read_automation_runs_meta(tx, actual_rev)
            {
                let unchanged = match (&payload_hash, meta.presence.as_str()) {
                    (None, AUTOMATION_RUNS_ABSENT) => true,
                    (Some(h), AUTOMATION_RUNS_NULL | AUTOMATION_RUNS_ARRAY) => {
                        h == &meta.content_hash
                    }
                    _ => false,
                };
                if unchanged {
                    continue;
                }
            }
            let existing: Option<String> = tx
                .query_row(
                    "SELECT payload FROM profile_state_documents WHERE domain = ?1",
                    [mutation.domain.as_str()],
                    |row| row.get(0),
                )
                .optional()?;
            let unchanged = match (&mutation.payload, &existing) {
                (None, None) => true,
                (Some(new_p), Some(old_p)) => new_p == old_p,
                _ => false,
            };
            if unchanged && mutation.domain != AUTOMATION_RUNS_DOMAIN {
                continue;
            }
        }

        updates.push(Prepared {
            mutation,
            payload_hash,
            parsed,
            domain_version,
            parts_legacy_rev,
        });
    }

    if updates.is_empty() {
        return Ok(WriteOutcome {
            changed: false,
            revision: actual_rev,
            changed_domains: Vec::new(),
        });
    }

    let next_rev = ensure_safe_js_integer(actual_rev + 1, 1)?;
    let mut changed_domains = Vec::with_capacity(updates.len());

    for item in updates {
        let updated_at =
            ensure_safe_js_integer(item.mutation.updated_at_ms.unwrap_or_else(now_epoch_ms), 0)?;
        let domain = item.mutation.domain.as_str();
        changed_domains.push(item.mutation.domain.clone());

        if domain == AUTOMATION_RUNS_DOMAIN {
            let normalized = try_write_automation_runs(
                tx,
                item.parsed.as_ref(),
                item.domain_version,
                next_rev,
                updated_at,
            )?;
            if normalized.is_some() {
                if item.mutation.payload.is_none() {
                    tx.execute(
                        &format!("DELETE FROM {TABLE_DOCUMENTS} WHERE domain = ?1"),
                        [domain],
                    )?;
                }
                continue;
            }
            clear_automation_runs(tx)?;
        }

        match (&item.mutation.payload, &item.payload_hash, &item.parsed) {
            (None, _, _) => {
                tx.execute(
                    &format!("DELETE FROM {TABLE_DOCUMENTS} WHERE domain = ?1"),
                    [domain],
                )?;
                delete_domain_parts(tx, domain)?;
            }
            (Some(payload), Some(hash), Some(val)) => {
                if let Some(legacy_rev) = item.parts_legacy_rev
                    && write_domain_parts(
                        tx,
                        PartWriteArgs {
                            domain,
                            payload,
                            value: val,
                            payload_hash: hash,
                            domain_version: item.domain_version,
                            revision: next_rev,
                            updated_at,
                            legacy_revision: legacy_rev,
                            diff_existing: true,
                        },
                    )?
                {
                    continue;
                }
                tx.execute(
                    &format!(
                        "INSERT INTO {TABLE_DOCUMENTS}
                         (domain, payload, domain_version, revision, updated_at, content_hash)
                         VALUES (?1, ?2, ?3, ?4, ?5, ?6)
                         ON CONFLICT(domain) DO UPDATE SET
                           payload = excluded.payload,
                           domain_version = excluded.domain_version,
                           revision = excluded.revision,
                           updated_at = excluded.updated_at,
                           content_hash = excluded.content_hash"
                    ),
                    params![
                        domain,
                        payload,
                        item.domain_version,
                        next_rev,
                        updated_at,
                        hash
                    ],
                )?;
                if is_split_domain(domain) {
                    let _ = write_domain_parts(
                        tx,
                        PartWriteArgs {
                            domain,
                            payload,
                            value: val,
                            payload_hash: hash,
                            domain_version: item.domain_version,
                            revision: next_rev,
                            updated_at,
                            legacy_revision: next_rev,
                            diff_existing: false,
                        },
                    )?;
                }
            }
            _ => {}
        }
    }

    tx.execute(
        "INSERT INTO profile_state_meta (key, value) VALUES (?1, ?2)
         ON CONFLICT(key) DO UPDATE SET value = excluded.value",
        [META_REVISION, &next_rev.to_string()],
    )?;

    Ok(WriteOutcome {
        changed: true,
        revision: next_rev,
        changed_domains,
    })
}

/// Atomically replaces the entire domain set from a JSON object root.
pub fn import_json_in_tx(
    tx: &Transaction<'_>,
    raw_json: &str,
    expected_revision: Option<i64>,
    updated_at_ms: Option<i64>,
) -> Result<i64> {
    let root: Value = serde_json::from_str(raw_json)?;
    let Some(obj) = root.as_object() else {
        return Err(Error::corrupt(
            None,
            "profile state JSON root must be an object",
        ));
    };
    let actual_rev = read_revision(tx)?;
    if let Some(expected) = expected_revision {
        ensure_safe_js_integer(expected, 0)?;
        if actual_rev != expected {
            return Err(Error::RevisionConflict {
                expected,
                actual: actual_rev,
            });
        }
    }
    let next_rev = ensure_safe_js_integer(actual_rev + 1, 1)?;
    let updated_at = ensure_safe_js_integer(updated_at_ms.unwrap_or_else(now_epoch_ms), 0)?;

    clear_automation_runs(tx)?;
    if has_document_parts_tables(tx)? {
        tx.execute(&format!("DELETE FROM {TABLE_DOCUMENT_PARTS}"), [])?;
        tx.execute(&format!("DELETE FROM {TABLE_DOCUMENT_PARTS_META}"), [])?;
    }
    tx.execute(&format!("DELETE FROM {TABLE_DOCUMENTS}"), [])?;

    for (domain, val) in obj {
        let payload = serde_json::to_string(val)?;
        let normalized_runs = if domain == AUTOMATION_RUNS_DOMAIN {
            try_write_automation_runs(
                tx,
                Some(val),
                PROFILE_STATE_DOCUMENT_VERSION,
                next_rev,
                updated_at,
            )?
            .is_some()
        } else {
            false
        };
        let stored_payload = if normalized_runs {
            "null".to_owned()
        } else {
            payload
        };
        let hash = sha256_hex(&stored_payload);
        tx.execute(
            &format!(
                "INSERT INTO {TABLE_DOCUMENTS}
                 (domain, payload, domain_version, revision, updated_at, content_hash)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6)"
            ),
            params![
                domain,
                stored_payload,
                PROFILE_STATE_DOCUMENT_VERSION,
                next_rev,
                updated_at,
                hash
            ],
        )?;
    }
    tx.execute(
        "INSERT INTO profile_state_meta (key, value) VALUES (?1, ?2)
         ON CONFLICT(key) DO UPDATE SET value = excluded.value",
        [META_REVISION, &next_rev.to_string()],
    )?;
    Ok(next_rev)
}
