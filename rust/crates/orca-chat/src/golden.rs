//! The same recorded sessions through this translation and today's (see the TS asset test).
use crate::{
    open::SCHEMA,
    rows,
    translate::{Put, Translator},
};
use orca_agents::claude::{Event, Translator as Frames};
use rusqlite::{Connection, types::ValueRef};
use serde_json::{Value, json};
use std::collections::HashMap;
use uuid::Uuid;

const CARDS: &str = include_str!("../assets/cards.jsonl");

fn fixture(name: &str) -> String {
    let file = match name {
        "fold" | "early-steer" | "miss" => format!("claude-adapter-capture-{name}"),
        "cards" => return CARDS.to_owned(),
        _ => format!("claude-lifecycle-capture-{name}"),
    };
    let path = format!(
        "{}/../../../src/main/claude/__fixtures__/{file}.jsonl",
        env!("CARGO_MANIFEST_DIR")
    );
    std::fs::read_to_string(path).unwrap()
}

/// Returns the ask keys used in place of the recorded prompt keys.
fn replay(db: &mut Connection, session: &str) -> HashMap<String, Uuid> {
    let tx = db.transaction().unwrap();
    rows::register(&tx, session, "workspace").unwrap();
    // The chat id is the CLI's own session id, as in the daemon.
    let cli = fixture(session)
        .lines()
        .filter_map(|l| serde_json::from_str::<Value>(l).ok())
        .find_map(|e| e["frame"]["session_id"].as_str().map(str::to_owned))
        .unwrap();
    let (mut frames, mut chat) = (Frames::default(), Translator::new(cli));
    let mut dispatched = HashMap::new();
    let mut keys: HashMap<String, Uuid> = HashMap::new();
    for line in fixture(session).lines().filter(|l| !l.trim().is_empty()) {
        let mut entry: Value = serde_json::from_str(line).unwrap();
        let now = 1000 + entry["at"].as_i64().unwrap_or(0);
        let mut puts: Vec<Put> = Vec::new();
        let event = match entry["kind"].as_str().unwrap() {
            "dispatch" => {
                let id = entry["clientMessageId"].as_str().unwrap().to_owned();
                let uuid = entry["sentUuid"].as_str().unwrap().to_owned();
                puts.push(chat.user(&id, &uuid, entry["text"].as_str().unwrap(), now));
                dispatched.insert(uuid, id);
                None
            }
            "prompt" => {
                let p = &entry["prompt"];
                let key = Uuid::new_v4();
                keys.insert(p["promptKey"].as_str().unwrap().into(), key);
                Some(Event::Request {
                    key,
                    request: json!({"type": "control_request", "request_id": p["requestId"],
                        "request": {"subtype": "can_use_tool", "tool_name": p["toolName"],
                            "input": p["input"], "tool_use_id": p["toolUseId"]}}),
                })
            }
            "prompt-cancelled" => Some(Event::NotAnswered(
                keys[entry["promptKey"].as_str().unwrap()],
            )),
            "frame" => Some(Event::Frame(entry["frame"].take())),
            _ => None,
        };
        if let Some(event) = event {
            for (event, raw) in frames.translate(event) {
                chat.apply(&event, raw.as_ref(), now, &mut puts);
            }
        }
        chat.streamed(&mut puts);
        rows::apply(&tx, session, puts.iter(), now).unwrap();
    }
    tx.commit().unwrap();
    keys
}

fn stored(db: &Connection, session: &str, columns: &[String]) -> Vec<Value> {
    let sql = format!(
        "SELECT {} FROM journal_items WHERE session_id=?1 ORDER BY ordinal",
        columns.join(",")
    );
    let mut query = db.prepare(&sql).unwrap();
    query
        .query_map([session], |row| {
            let mut out = serde_json::Map::new();
            for (i, name) in columns.iter().enumerate() {
                let value = match row.get_ref(i)? {
                    ValueRef::Integer(n) => json!(n),
                    ValueRef::Real(n) => json!(n as i64),
                    ValueRef::Text(t) if name.ends_with("_json") => {
                        serde_json::from_slice(t).unwrap()
                    }
                    ValueRef::Text(t) => json!(String::from_utf8_lossy(t)),
                    _ => Value::Null,
                };
                out.insert(name.clone(), value);
            }
            Ok(Value::Object(out))
        })
        .unwrap()
        .collect::<Result<_, _>>()
        .unwrap()
}

#[test]
fn rows_equal_the_ones_today_writes() {
    let golden: serde_json::Map<String, Value> =
        serde_json::from_str(include_str!("../assets/golden-rows.json")).unwrap();
    let mut differences = String::new();
    for (session, expected) in &golden {
        let mut db = Connection::open_in_memory().unwrap();
        db.execute_batch(SCHEMA).unwrap();
        let keys = replay(&mut db, session);
        let expected = expected.as_array().unwrap();
        let columns: Vec<String> = expected[0].as_object().unwrap().keys().cloned().collect();
        let actual = stored(&db, session, &columns);
        if actual.len() != expected.len() {
            differences += &format!(
                "{session}: {} rows, expected {}\n",
                actual.len(),
                expected.len()
            );
        }
        for (a, e) in actual.iter().zip(expected) {
            // Ids only: our ask keys, and the number of a result the CLI gave no id.
            let mut a = a.to_string();
            for (recorded, ours) in &keys {
                a = a.replace(&ours.to_string(), recorded);
            }
            if let Some(at) = a.find("orcad%3A") {
                let ours = a[at..at + 44].to_owned();
                a = a.replace(&ours, "acquisition%3A8");
            }
            // Today opens a thinking row at its block start; the daemon sees the first delta.
            let mut a: Value = serde_json::from_str(&a).unwrap();
            if e["message_role"] == "reasoning" {
                for column in ["payload_json", "placement_json"] {
                    a[column]["observedAt"] = e[column]["observedAt"].clone();
                }
            }
            for (name, want) in e.as_object().unwrap() {
                let got = &a[name];
                if got != want {
                    differences += &format!(
                        "{session} #{} {name}\n   want {want}\n    got {got}\n",
                        e["ordinal"]
                    );
                }
            }
        }
    }
    assert!(differences.is_empty(), "{differences}");
}
