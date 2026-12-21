//! Decodes `mobile/rpc-foundation/goldens/*.json` exactly as
//! `mobile/src/test-support/rpc-recording/goldens/golden-value-pool.ts` does.
use serde_json::{Map, Value};
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

pub const OBSERVATION_FIELDS: [&str; 5] = ["sender", "payloads", "settlements", "state", "effects"];

#[derive(Debug, Clone)]
pub struct Checkpoint {
    pub id: String,
    pub fields: BTreeMap<&'static str, Value>,
}

#[derive(Debug, Clone)]
pub struct Golden {
    pub id: String,
    pub operation: String,
    pub family: String,
    pub named_deltas: Vec<String>,
    pub checkpoints: Vec<Checkpoint>,
}

/// JS `JSON.stringify` of a number: integral values print without a fraction.
fn number_text(n: &serde_json::Number) -> String {
    if let Some(f) = n.as_f64() {
        if n.is_f64() && f.is_finite() && f.fract() == 0.0 && f.abs() < 1e21 {
            return if f == 0.0 {
                "0".into()
            } else {
                format!("{f:.0}")
            };
        }
    }
    n.to_string()
}

fn utf16_cmp(a: &str, b: &str) -> std::cmp::Ordering {
    a.encode_utf16().cmp(b.encode_utf16())
}

/// Port of `canonicalJson`: object keys sorted by UTF-16 code unit, no whitespace.
pub fn canonical_json(v: &Value) -> String {
    match v {
        Value::Null => "null".into(),
        Value::Bool(b) => b.to_string(),
        Value::Number(n) => number_text(n),
        Value::String(s) => Value::String(s.clone()).to_string(),
        Value::Array(a) => format!(
            "[{}]",
            a.iter().map(canonical_json).collect::<Vec<_>>().join(",")
        ),
        Value::Object(o) => {
            let mut keys: Vec<&String> = o.keys().collect();
            keys.sort_by(|a, b| utf16_cmp(a, b));
            let parts: Vec<String> = keys
                .iter()
                .map(|k| format!("{}:{}", Value::String((*k).clone()), canonical_json(&o[*k])))
                .collect();
            format!("{{{}}}", parts.join(","))
        }
    }
}

/// First 12 hex chars of SHA-256 over the canonical JSON (`valueHash`).
pub fn value_hash(v: &Value) -> String {
    let digest = Sha256::digest(canonical_json(v).as_bytes());
    digest.iter().take(6).map(|b| format!("{b:02x}")).collect()
}

fn as_obj<'a>(v: &'a Value, what: &str) -> Result<&'a Map<String, Value>, String> {
    v.as_object()
        .ok_or_else(|| format!("{what} is not an object"))
}

pub fn decode_golden(file: &Value, id: &str) -> Result<Golden, String> {
    let root = as_obj(file, &format!("golden {id}"))?;
    let text = |k: &str| {
        root.get(k)
            .and_then(Value::as_str)
            .map(str::to_owned)
            .ok_or_else(|| format!("golden {id} is missing {k}"))
    };
    let named_deltas = root
        .get("namedDeltas")
        .and_then(Value::as_array)
        .ok_or_else(|| format!("golden {id} is missing namedDeltas"))?
        .iter()
        .map(|v| v.as_str().map_or_else(|| v.to_string(), str::to_owned))
        .collect();
    let values = as_obj(root.get("values").ok_or("missing values")?, "values")?;
    let recording = as_obj(
        root.get("recording").ok_or("missing recording")?,
        "recording",
    )?;
    for (hash, value) in values {
        if &value_hash(value) != hash {
            return Err(format!(
                "golden {id}: value {hash} does not hash to its pool key"
            ));
        }
    }
    let mut referenced = BTreeSet::new();
    let mut resolve = |h: &Value, at: &str| -> Result<Value, String> {
        let key = h.as_str().filter(|k| values.contains_key(*k));
        let key = key.ok_or_else(|| format!("golden {id}: value {h} missing from pool ({at})"))?;
        referenced.insert(key.to_owned());
        Ok(values[key].clone())
    };
    let mut checkpoints = vec![];
    for cp in recording
        .get("checkpoints")
        .and_then(Value::as_array)
        .ok_or("missing checkpoints")?
    {
        let cpid = cp
            .get("id")
            .and_then(Value::as_str)
            .ok_or("checkpoint without id")?
            .to_owned();
        let obs = as_obj(
            cp.get("observation").ok_or("missing observation")?,
            "observation",
        )?;
        let mut fields = BTreeMap::new();
        for field in OBSERVATION_FIELDS {
            let raw = obs
                .get(field)
                .ok_or_else(|| format!("{cpid}.{field} missing"))?;
            let at = format!("{cpid}.{field}");
            let resolved = match field {
                "sender" | "payloads" | "effects" => Value::Array(
                    raw.as_array()
                        .ok_or_else(|| format!("{at} is not a list"))?
                        .iter()
                        .map(|h| resolve(h, &at))
                        .collect::<Result<_, _>>()?,
                ),
                "settlements" => Value::Object(
                    raw.as_object()
                        .ok_or_else(|| format!("{at} is not a map"))?
                        .iter()
                        .map(|(k, h)| Ok((k.clone(), resolve(h, &at)?)))
                        .collect::<Result<Map<_, _>, String>>()?,
                ),
                _ => resolve(raw, &at)?,
            };
            fields.insert(field, resolved);
        }
        checkpoints.push(Checkpoint { id: cpid, fields });
    }
    let orphans: Vec<&String> = values.keys().filter(|k| !referenced.contains(*k)).collect();
    if !orphans.is_empty() {
        return Err(format!("golden {id}: unreferenced pool values {orphans:?}"));
    }
    Ok(Golden {
        id: id.into(),
        operation: text("operation")?,
        family: text("family")?,
        named_deltas,
        checkpoints,
    })
}

pub fn load_dir_report(dir: &Path) -> Result<(Vec<Golden>, Vec<String>), String> {
    let mut paths: Vec<_> = std::fs::read_dir(dir)
        .map_err(|e| format!("{}: {e}", dir.display()))?
        .filter_map(Result::ok)
        .map(|e| e.path())
        .filter(|p| p.extension().is_some_and(|x| x == "json"))
        .collect();
    paths.sort();
    let (mut ok, mut errs) = (vec![], vec![]);
    for p in paths {
        let id = p.file_stem().and_then(|s| s.to_str()).unwrap_or_default();
        let res = std::fs::read_to_string(&p)
            .map_err(|e| format!("{}: {e}", p.display()))
            .and_then(|t| serde_json::from_str::<Value>(&t).map_err(|e| format!("{id}: {e}")))
            .and_then(|j| decode_golden(&j, id));
        match res {
            Ok(g) => ok.push(g),
            Err(e) => errs.push(e),
        }
    }
    Ok((ok, errs))
}

pub fn load_dir(dir: &Path) -> Result<Vec<Golden>, String> {
    let (ok, errs) = load_dir_report(dir)?;
    if errs.is_empty() {
        Ok(ok)
    } else {
        Err(errs.join("\n"))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn canonical_json_matches_js_sort_and_numbers() {
        assert_eq!(canonical_json(&json!({"b": 1, "a": 2})), r#"{"a":2,"b":1}"#);
        assert_eq!(canonical_json(&json!(-0.0)), "0");
        assert_eq!(canonical_json(&json!(42.0)), "42");
        assert_eq!(canonical_json(&json!(1.5)), "1.5");
        let v = json!({"a": 1});
        assert_eq!(value_hash(&v).len(), 12);
    }

    #[test]
    fn decode_rejects_bad_hash_and_orphans() {
        let entry = json!({"ok": true});
        let h = value_hash(&entry);
        let bad = json!({
            "operation": "op",
            "family": "fam",
            "namedDeltas": [],
            "values": { "000000000000": entry },
            "recording": { "scenario": "s", "checkpoints": [] }
        });
        assert!(decode_golden(&bad, "bad").unwrap_err().contains("hash"));
        let mut values = Map::new();
        values.insert(h, entry);
        let orphan = json!({
            "operation": "op",
            "family": "fam",
            "namedDeltas": [],
            "values": values,
            "recording": { "scenario": "s", "checkpoints": [] }
        });
        assert!(decode_golden(&orphan, "o")
            .unwrap_err()
            .contains("unreferenced"));
    }
}
