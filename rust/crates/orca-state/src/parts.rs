//! Split-domain document part storage matching
//! `src/main/persistence/profile-state/document-parts/`.

use std::collections::{HashMap, HashSet};

use rusqlite::{Connection, OptionalExtension, Transaction, params};
use serde_json::Value;

use crate::documents::DocumentRecord;
use crate::error::{Error, Result};
use crate::schema::{
    TABLE_DOCUMENT_PARTS, TABLE_DOCUMENT_PARTS_META, ensure_safe_js_integer,
    has_document_parts_tables, is_sha256_hex, sha256_hex,
};

const PART_ORDINAL_GAP: i64 = 65_536;
const PART_INTERIOR_STEP: i64 = 1_024;

/// Exact split-domain nesting depths from `profile-state-document-parts.ts:24-35`.
pub fn split_domain_depth(domain: &str) -> Option<usize> {
    match domain {
        "workspaceSessionsByHostId" | "remoteLayoutSnapshots" => Some(3),
        "workspaceSession" => Some(2),
        "worktreeMeta"
        | "worktreeMetaByIdentity"
        | "worktreeIdentityAliases"
        | "worktreeLineageById"
        | "workspaceLineageByChildKey"
        | "crossStoreLineageByChildKey" => Some(1),
        _ => None,
    }
}

pub fn is_split_domain(domain: &str) -> bool {
    split_domain_depth(domain).is_some()
}

#[derive(Debug)]
pub(crate) struct PartsMeta {
    pub domain_version: i64,
    pub revision: i64,
    pub updated_at: i64,
    pub content_hash: String,
    pub legacy_revision: Option<i64>,
}

pub(crate) struct PartWriteArgs<'a> {
    pub domain: &'a str,
    pub payload: &'a str,
    pub value: &'a Value,
    pub payload_hash: &'a str,
    pub domain_version: i64,
    pub revision: i64,
    pub updated_at: i64,
    pub legacy_revision: i64,
    pub diff_existing: bool,
}

fn read_parts_meta(conn: &Connection, domain: &str) -> Result<Option<PartsMeta>> {
    if !has_document_parts_tables(conn)? {
        return Ok(None);
    }
    let row = conn
        .query_row(
            "SELECT domain_version, revision, updated_at, content_hash, legacy_revision
             FROM profile_state_document_parts_meta WHERE domain = ?1",
            [domain],
            |row| {
                Ok(PartsMeta {
                    domain_version: row.get(0)?,
                    revision: row.get(1)?,
                    updated_at: row.get(2)?,
                    content_hash: row.get(3)?,
                    legacy_revision: row.get(4)?,
                })
            },
        )
        .optional()?;
    if let Some(meta) = &row {
        ensure_safe_js_integer(meta.domain_version, 1)?;
        ensure_safe_js_integer(meta.revision, 1)?;
        ensure_safe_js_integer(meta.updated_at, 0)?;
        if !is_sha256_hex(&meta.content_hash) {
            return Err(Error::corrupt(
                Some(domain.to_owned()),
                "invalid document parts meta hash",
            ));
        }
        if let Some(lr) = meta.legacy_revision {
            ensure_safe_js_integer(lr, 1)?;
        }
    }
    Ok(row)
}

pub(crate) fn read_authoritative_parts_meta(
    conn: &Connection,
    domain: &str,
    legacy_revision: i64,
) -> Result<Option<PartsMeta>> {
    let Some(meta) = read_parts_meta(conn, domain)? else {
        return Ok(None);
    };
    if meta.legacy_revision == Some(legacy_revision) {
        Ok(Some(meta))
    } else {
        Ok(None)
    }
}

pub(crate) fn read_split_document(
    conn: &Connection,
    domain: &str,
    legacy_revision: i64,
) -> Result<Option<DocumentRecord>> {
    if !is_split_domain(domain) {
        return Ok(None);
    }
    let Some(meta) = read_authoritative_parts_meta(conn, domain, legacy_revision)? else {
        return Ok(None);
    };
    let mut stmt = conn.prepare(
        "SELECT part_key, payload, content_hash
         FROM profile_state_document_parts
         WHERE domain = ?1 ORDER BY ordinal",
    )?;
    let rows = stmt.query_map([domain], |row| {
        Ok((
            row.get::<_, String>(0)?,
            row.get::<_, String>(1)?,
            row.get::<_, String>(2)?,
        ))
    })?;
    let mut parts = Vec::new();
    for row in rows {
        let (part_key, payload, hash) = row?;
        if sha256_hex(&payload) != hash {
            return Err(Error::corrupt(
                Some(domain.to_owned()),
                "document part hash mismatch",
            ));
        }
        let path: Vec<String> = serde_json::from_str(&part_key).map_err(|_| {
            Error::corrupt(Some(domain.to_owned()), "invalid document part key json")
        })?;
        parts.push((path, payload));
    }
    let payload = assemble_parts(&parts);
    if sha256_hex(&payload) != meta.content_hash {
        return Err(Error::corrupt(
            Some(domain.to_owned()),
            "reassembled document parts hash mismatch",
        ));
    }
    Ok(Some(DocumentRecord {
        domain: domain.to_owned(),
        payload,
        domain_version: meta.domain_version,
        revision: meta.revision,
        updated_at: meta.updated_at,
        content_hash: meta.content_hash,
    }))
}

fn split_value(value: &Value, depth: usize) -> Result<Vec<(Vec<String>, String, String)>> {
    fn visit(
        current: &Value,
        path: &mut Vec<String>,
        remaining: usize,
        out: &mut Vec<(Vec<String>, String, String)>,
    ) -> Result<()> {
        if remaining > 0
            && let Some(obj) = current.as_object()
            && !obj.is_empty()
        {
            for (k, v) in obj {
                path.push(k.clone());
                visit(v, path, remaining - 1, out)?;
                path.pop();
            }
            return Ok(());
        }
        let payload = serde_json::to_string(current)?;
        let key = serde_json::to_string(path)?;
        out.push((path.clone(), key, payload));
        Ok(())
    }
    let mut path = Vec::new();
    let mut out = Vec::new();
    visit(value, &mut path, depth, &mut out)?;
    Ok(out)
}

/// Reassembles depth-first ordered parts matching `emitProfileStateDomainPayload` in TS.
pub fn assemble_parts(parts: &[(Vec<String>, String)]) -> String {
    let mut out = String::new();
    let mut open: &[String] = &[];
    let mut opened = 0usize;
    let mut pending_root: Option<&str> = None;

    for (count, (path, payload)) in parts.iter().enumerate() {
        let mut common = 0usize;
        while common < opened
            && path.len() > 1
            && common < path.len() - 1
            && open.get(common) == path.get(common)
        {
            common += 1;
        }
        if count == 0 {
            if path.is_empty() {
                pending_root = Some(payload.as_str());
                continue;
            }
            out.push('{');
        } else {
            if let Some(root) = pending_root.take() {
                out.push('{');
                out.push_str(root);
            }
            for _ in 0..opened.saturating_sub(common) {
                out.push('}');
            }
            out.push(',');
        }
        if path.len() > 1 {
            for seg in &path[common..path.len() - 1] {
                if let Ok(key) = serde_json::to_string(seg) {
                    out.push_str(&key);
                    out.push_str(":{");
                }
            }
        }
        if let Some(last) = path.last()
            && let Ok(key) = serde_json::to_string(last)
        {
            out.push_str(&key);
            out.push(':');
        }
        out.push_str(payload);
        open = path.as_slice();
        opened = path.len().saturating_sub(1);
    }

    if parts.is_empty() {
        out.push_str("{}");
    } else if let Some(root) = pending_root {
        out.push_str(root);
    } else {
        for _ in 0..=opened {
            out.push('}');
        }
    }
    out
}

fn assign_ordinals(keys: &[String], previous: &HashMap<String, i64>) -> Vec<i64> {
    let n = keys.len();
    if n == 0 {
        return Vec::new();
    }
    let mut prev_ok = true;
    let mut last: Option<i64> = None;
    let mut out = Vec::with_capacity(n);
    for key in keys {
        match previous.get(key) {
            Some(&ord) if last.is_none_or(|l| ord > l) => {
                out.push(Some(ord));
                last = Some(ord);
            }
            _ => {
                prev_ok = false;
                out.push(None);
            }
        }
    }
    if prev_ok {
        return out.into_iter().flatten().collect();
    }
    let mut result = vec![0_i64; n];
    let mut i = 0usize;
    while i < n {
        if let Some(ord) = out[i] {
            result[i] = ord;
            i += 1;
            continue;
        }
        let start = i;
        while i < n && out[i].is_none() {
            i += 1;
        }
        let count = (i - start) as i64;
        let low = if start > 0 {
            Some(result[start - 1])
        } else {
            None
        };
        let high = if i < n { out[i] } else { None };
        match (low, high) {
            (Some(l), Some(h)) => {
                let step = ((h - l) / (count + 1)).min(PART_INTERIOR_STEP);
                if step < 1 {
                    return (0..n).map(|idx| idx as i64 * PART_ORDINAL_GAP).collect();
                }
                for offset in 0..count {
                    result[start + offset as usize] = l + step * (offset + 1);
                }
            }
            (Some(l), None) => {
                for offset in 0..count {
                    let Some(val) = l.checked_add(PART_ORDINAL_GAP * (offset + 1)) else {
                        return (0..n).map(|idx| idx as i64 * PART_ORDINAL_GAP).collect();
                    };
                    result[start + offset as usize] = val;
                }
            }
            (None, Some(h)) => {
                let Some(base) = h.checked_sub((count + 1) * PART_ORDINAL_GAP) else {
                    return (0..n).map(|idx| idx as i64 * PART_ORDINAL_GAP).collect();
                };
                for offset in 0..count {
                    result[start + offset as usize] = base + PART_ORDINAL_GAP * (offset + 1);
                }
            }
            (None, None) => {
                return (0..n).map(|idx| idx as i64 * PART_ORDINAL_GAP).collect();
            }
        }
    }
    result
}

pub(crate) fn delete_domain_parts(tx: &Transaction<'_>, domain: &str) -> Result<()> {
    if !has_document_parts_tables(tx)? {
        return Ok(());
    }
    tx.execute(
        &format!("DELETE FROM {TABLE_DOCUMENT_PARTS} WHERE domain = ?1"),
        [domain],
    )?;
    tx.execute(
        &format!("DELETE FROM {TABLE_DOCUMENT_PARTS_META} WHERE domain = ?1"),
        [domain],
    )?;
    Ok(())
}

pub(crate) fn write_domain_parts(tx: &Transaction<'_>, args: PartWriteArgs<'_>) -> Result<bool> {
    let Some(depth) = split_domain_depth(args.domain) else {
        return Ok(false);
    };
    if !has_document_parts_tables(tx)? {
        return Ok(false);
    }
    let split = split_value(args.value, depth)?;
    let check_pairs: Vec<(Vec<String>, String)> = split
        .iter()
        .map(|(p, _, pl)| (p.clone(), pl.clone()))
        .collect();
    if assemble_parts(&check_pairs) != args.payload {
        delete_domain_parts(tx, args.domain)?;
        return Ok(false);
    }

    let mut existing = HashMap::new();
    if args.diff_existing {
        let mut stmt = tx.prepare(&format!(
            "SELECT part_key, ordinal, content_hash FROM {TABLE_DOCUMENT_PARTS} WHERE domain = ?1"
        ))?;
        let rows = stmt.query_map([args.domain], |row| {
            Ok((
                row.get::<_, String>(0)?,
                row.get::<_, i64>(1)?,
                row.get::<_, String>(2)?,
            ))
        })?;
        for row in rows {
            let (k, ord, hash) = row?;
            existing.insert(k, (ord, hash));
        }
    } else {
        tx.execute(
            &format!("DELETE FROM {TABLE_DOCUMENT_PARTS} WHERE domain = ?1"),
            [args.domain],
        )?;
    }

    let prev_ords: HashMap<String, i64> =
        existing.iter().map(|(k, (o, _))| (k.clone(), *o)).collect();
    let keys: Vec<String> = split.iter().map(|(_, k, _)| k.clone()).collect();
    let ordinals = assign_ordinals(&keys, &prev_ords);
    let mut kept_keys = HashSet::with_capacity(keys.len());

    for (idx, (_, key, part_payload)) in split.iter().enumerate() {
        let ord = ordinals[idx];
        let part_hash = sha256_hex(part_payload);
        kept_keys.insert(key.as_str());
        match existing.get(key) {
            None => {
                tx.execute(
                    &format!(
                        "INSERT INTO {TABLE_DOCUMENT_PARTS}
                         (domain, part_key, ordinal, payload, content_hash)
                         VALUES (?1, ?2, ?3, ?4, ?5)"
                    ),
                    params![args.domain, key, ord, part_payload, part_hash],
                )?;
            }
            Some((_, prev_hash)) if *prev_hash != part_hash => {
                tx.execute(
                    &format!(
                        "UPDATE {TABLE_DOCUMENT_PARTS}
                         SET ordinal = ?1, payload = ?2, content_hash = ?3
                         WHERE domain = ?4 AND part_key = ?5"
                    ),
                    params![ord, part_payload, part_hash, args.domain, key],
                )?;
            }
            Some((prev_ord, _)) if *prev_ord != ord => {
                tx.execute(
                    &format!(
                        "UPDATE {TABLE_DOCUMENT_PARTS}
                         SET ordinal = ?1 WHERE domain = ?2 AND part_key = ?3"
                    ),
                    params![ord, args.domain, key],
                )?;
            }
            Some(_) => {}
        }
    }
    for key in existing.keys() {
        if !kept_keys.contains(key.as_str()) {
            tx.execute(
                &format!("DELETE FROM {TABLE_DOCUMENT_PARTS} WHERE domain = ?1 AND part_key = ?2"),
                params![args.domain, key],
            )?;
        }
    }

    tx.execute(
        &format!(
            "INSERT INTO {TABLE_DOCUMENT_PARTS_META}
             (domain, domain_version, revision, updated_at, content_hash, legacy_revision)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6)
             ON CONFLICT(domain) DO UPDATE SET
               domain_version = excluded.domain_version,
               revision = excluded.revision,
               updated_at = excluded.updated_at,
               content_hash = excluded.content_hash,
               legacy_revision = excluded.legacy_revision"
        ),
        params![
            args.domain,
            args.domain_version,
            args.revision,
            args.updated_at,
            args.payload_hash,
            args.legacy_revision
        ],
    )?;
    Ok(true)
}
