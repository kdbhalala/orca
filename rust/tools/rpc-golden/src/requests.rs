//! Wire requests a golden recorded, with the reply the scenario scripted for each.
use crate::golden::Golden;
use serde_json::{Map, Value};
use std::collections::{BTreeMap, BTreeSet};

#[derive(Debug, Clone)]
pub enum Expected {
    /// The scenario scripted this reply (`{id, ok, result|error}`).
    Reply(Value),
    /// The scenario never answered; a live server's reply cannot be judged.
    Unanswered,
    /// The client side rejected the call (no reply frame existed).
    Rejected,
}

#[derive(Debug, Clone)]
pub struct Request {
    pub golden: String,
    pub name: String,
    pub method: String,
    /// The recorded request frame minus `id` and `deviceToken`.
    pub frame: Map<String, Value>,
    pub expected: Expected,
}

pub fn requests_of(g: &Golden) -> Vec<Request> {
    let mut expected: BTreeMap<String, Expected> = BTreeMap::new();
    let mut order: Vec<(String, Map<String, Value>)> = vec![];
    let mut seen = BTreeSet::new();
    for cp in &g.checkpoints {
        for s in cp.fields["sender"].as_array().into_iter().flatten() {
            let (Some(name), Some(st)) = (s["name"].as_str(), s.get("settlement")) else {
                continue;
            };
            let e = match st["status"].as_str() {
                Some("fulfilled") => Expected::Reply(st["value"].clone()),
                Some("rejected") => Expected::Rejected,
                _ => Expected::Unanswered,
            };
            expected.insert(name.to_owned(), e);
        }
        for p in cp.fields["payloads"].as_array().into_iter().flatten() {
            let Some(name) = p["name"].as_str() else {
                continue;
            };
            let Some(Ok(Value::Object(frame))) =
                p["json"].as_str().map(serde_json::from_str::<Value>)
            else {
                continue;
            };
            if frame.get("method").and_then(Value::as_str).is_some() && seen.insert(name.to_owned())
            {
                order.push((name.to_owned(), frame));
            }
        }
    }
    order
        .into_iter()
        .map(|(name, mut frame)| {
            frame.remove("id");
            frame.remove("deviceToken");
            let method = frame["method"].as_str().unwrap_or_default().to_owned();
            let expected = expected.remove(&name).unwrap_or(Expected::Unanswered);
            Request {
                golden: g.id.clone(),
                name,
                method,
                frame,
                expected,
            }
        })
        .collect()
}

/// Methods ranked by the number of goldens that send them (ties: more requests, then name).
pub fn census(goldens: &[Golden]) -> Vec<(String, usize, usize)> {
    let mut by: BTreeMap<String, (BTreeSet<String>, usize)> = BTreeMap::new();
    for g in goldens {
        for r in requests_of(g) {
            let e = by.entry(r.method).or_default();
            e.0.insert(g.id.clone());
            e.1 += 1;
        }
    }
    let mut rows: Vec<_> = by
        .into_iter()
        .map(|(m, (gs, n))| (m, gs.len(), n))
        .collect();
    rows.sort_by(|a, b| b.1.cmp(&a.1).then(b.2.cmp(&a.2)).then(a.0.cmp(&b.0)));
    rows
}
