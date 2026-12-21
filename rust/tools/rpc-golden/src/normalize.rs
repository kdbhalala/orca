//! Response normalization for replay, plus the `firstDifference` walk `rpc:diff` reports with.
use crate::golden::canonical_json;
use serde_json::Value;

/// Drops fields that differ per run and never matter to a client: the frame id and `_meta`.
pub fn normalize_response(v: &Value) -> Value {
    match v {
        Value::Object(o) => Value::Object(
            o.iter()
                .filter(|(k, _)| !matches!(k.as_str(), "id" | "_meta"))
                .map(|(k, v)| (k.clone(), v.clone()))
                .collect(),
        ),
        other => other.clone(),
    }
}

/// Port of `firstDifference`: the first differing JSON path, keys visited in sorted order.
pub fn first_difference(expected: &Value, actual: &Value, path: &str) -> (String, Value, Value) {
    let here = || (path.to_owned(), expected.clone(), actual.clone());
    match (expected, actual) {
        (Value::Array(l), Value::Array(r)) => {
            let idx = l.iter().enumerate().find(|(i, e)| {
                r.get(*i)
                    .is_none_or(|a| canonical_json(e) != canonical_json(a))
            });
            match idx {
                Some((i, e)) if i < r.len() => first_difference(e, &r[i], &format!("{path}[{i}]")),
                _ => here(),
            }
        }
        (Value::Object(l), Value::Object(r)) => {
            let mut keys: Vec<&String> = l.keys().chain(r.keys()).collect();
            keys.sort_by(|a, b| a.encode_utf16().cmp(b.encode_utf16()));
            keys.dedup();
            let key = keys.into_iter().find(|k| {
                canonical_json(l.get(*k).unwrap_or(&Value::Null))
                    != canonical_json(r.get(*k).unwrap_or(&Value::Null))
                    || l.contains_key(*k) != r.contains_key(*k)
            });
            match key {
                Some(k) if l.contains_key(k) && r.contains_key(k) => {
                    first_difference(&l[k], &r[k], &format!("{path}.{k}"))
                }
                _ => here(),
            }
        }
        _ => here(),
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Level {
    /// `ok` flag and `error.code` only; right for a server on different fixture data.
    Shape,
    /// Whole normalized reply, canonical-JSON equal.
    Full,
}

/// None when the actual reply satisfies the expectation, else a one-line reason.
pub fn compare(expected: &Value, actual: &Value, level: Level) -> Option<String> {
    let (e, a) = (normalize_response(expected), normalize_response(actual));
    match level {
        Level::Shape => {
            let code = |v: &Value| v["error"]["code"].as_str().map(str::to_owned);
            if e["ok"] != a["ok"] || code(&e) != code(&a) {
                Some(format!(
                    "expected ok={} code={:?}, got ok={} code={:?}",
                    e["ok"],
                    code(&e),
                    a["ok"],
                    code(&a)
                ))
            } else {
                None
            }
        }
        Level::Full => (canonical_json(&e) != canonical_json(&a)).then(|| {
            let (p, x, y) = first_difference(&e, &a, "");
            format!(
                "at {} expected {} got {}",
                if p.is_empty() { "<root>" } else { &p },
                trunc(&x),
                trunc(&y)
            )
        }),
    }
}

pub fn trunc(v: &Value) -> String {
    let s = v.to_string();
    if s.len() > 600 {
        format!("{}…", s.chars().take(600).collect::<String>())
    } else {
        s
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn normalize_and_compare_ignore_frame_id_and_meta() {
        let a = json!({"id": "1", "ok": true, "result": {"x": 1}, "_meta": {"runtimeId": "a"}});
        let b = json!({"id": "2", "ok": true, "result": {"x": 1}, "_meta": {"runtimeId": "b"}});
        assert_eq!(compare(&a, &b, Level::Full), None);
        assert_eq!(compare(&a, &b, Level::Shape), None);

        let c = json!({"id": "3", "ok": true, "result": {"x": 2}, "_meta": {"runtimeId": "c"}});
        assert_eq!(compare(&a, &c, Level::Shape), None);
        assert!(compare(&a, &c, Level::Full).unwrap().contains(".result.x"));

        let err = json!({"ok": false, "error": {"code": "not_found", "message": "x"}});
        assert!(compare(&a, &err, Level::Shape)
            .unwrap()
            .contains("not_found"));
    }
}
