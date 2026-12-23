//! One session's ordered event stream, bounded in bytes and in events.
use super::events::{ChatEvent, Translated};
use serde_json::{Value, json};
use std::{
    collections::VecDeque,
    sync::{Arc, Mutex, MutexGuard},
};
use tokio::sync::watch;
use uuid::Uuid;

pub const MAX_BYTES: usize = 4 * 1024 * 1024;
pub const MAX_EVENTS: usize = 4096;
/// A larger record keeps only its identity, so that every transport can carry it.
pub const MAX_RECORD: usize = 2 * 1024 * 1024;

#[derive(Debug, PartialEq)]
pub enum Read {
    /// The requested sequence number is not in the buffer.
    Gap { first: u64, next: u64 },
    /// Serialized records, oldest first. Empty when the reader is up to date.
    Records(Vec<Arc<str>>),
}

#[derive(Debug)]
pub struct Snapshot {
    pub first: u64,
    pub next: u64,
    /// Kept outside the buffer: a new reader sees them even after eviction.
    pub open_asks: Vec<Arc<str>>,
    pub ended: bool,
}

struct State {
    records: VecDeque<Arc<str>>,
    first: u64,
    bytes: usize,
    asks: Vec<(Uuid, Arc<str>)>,
    ended: bool,
}

pub struct Log {
    state: Mutex<State>,
    next: watch::Sender<u64>,
}

impl Log {
    pub fn new(first: u64) -> Self {
        Self {
            state: Mutex::new(State {
                records: VecDeque::new(),
                first,
                bytes: 0,
                asks: Vec::new(),
                ended: false,
            }),
            next: watch::Sender::new(first),
        }
    }

    fn state(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Changes whenever a record is added.
    pub fn watch(&self) -> watch::Receiver<u64> {
        self.next.subscribe()
    }

    pub fn next(&self) -> u64 {
        *self.next.borrow()
    }

    /// Never blocks on a reader.
    pub fn push(&self, events: Vec<Translated>) {
        let mut state = self.state();
        let mut next = state.first + state.records.len() as u64;
        for (event, raw) in events {
            let ask = match event {
                ChatEvent::Ask { ask_key, .. } => Some(ask_key),
                ChatEvent::Answered { ask_key } | ChatEvent::NotAnswered { ask_key } => {
                    state.asks.retain(|(k, _)| *k != ask_key);
                    None
                }
                ChatEvent::Ended { .. } => {
                    state.asks.clear();
                    state.ended = true;
                    None
                }
                _ => None,
            };
            let record = record(next, &event, raw);
            next += 1;
            if let Some(key) = ask {
                state.asks.push((key, record.clone()));
            }
            state.bytes += record.len();
            state.records.push_back(record);
            while state.records.len() > MAX_EVENTS
                || (state.bytes > MAX_BYTES && state.records.len() > 1)
            {
                if let Some(old) = state.records.pop_front() {
                    state.bytes -= old.len();
                    state.first += 1;
                }
            }
        }
        drop(state);
        self.next.send_replace(next);
    }

    /// `from` 0 means the oldest record that is still here.
    pub fn read(&self, from: u64, max_bytes: usize) -> Read {
        let state = self.state();
        let next = state.first + state.records.len() as u64;
        let from = if from == 0 { state.first } else { from };
        if from < state.first || from > next {
            return Read::Gap {
                first: state.first,
                next,
            };
        }
        let mut bytes = 0;
        Read::Records(
            state
                .records
                .iter()
                .skip((from - state.first) as usize)
                .take_while(|r| {
                    let fits = bytes == 0 || bytes + r.len() <= max_bytes;
                    bytes += r.len();
                    fits
                })
                .cloned()
                .collect(),
        )
    }

    pub fn snapshot(&self) -> Snapshot {
        let state = self.state();
        Snapshot {
            first: state.first,
            next: state.first + state.records.len() as u64,
            open_asks: state.asks.iter().map(|(_, r)| r.clone()).collect(),
            ended: state.ended,
        }
    }
}

fn record(seq: u64, event: &ChatEvent, raw: Option<Value>) -> Arc<str> {
    let mut value = serde_json::to_value(event).unwrap_or_else(|_| json!({"type":"frame"}));
    value["seq"] = json!(seq);
    if let Some(raw) = raw {
        value["raw"] = raw;
    }
    let text = value.to_string();
    if text.len() <= MAX_RECORD {
        return text.into();
    }
    let mut stub = json!({"seq":seq,"type":value["type"],"truncated":true});
    for key in ["askKey", "tool", "toolUseId", "messageId"] {
        if let Some(v) = value.get(key) {
            stub[key] = v.clone();
        }
    }
    stub.to_string().into()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn frames(n: usize) -> Vec<Translated> {
        (0..n).map(|_| (ChatEvent::Frame, None)).collect()
    }

    #[test]
    fn replay_gap_and_open_asks_survive_eviction() {
        let log = Log::new(1);
        let key = Uuid::new_v4();
        log.push(vec![(
            ChatEvent::Ask {
                ask_key: key,
                tool: "Bash".into(),
                tool_use_id: "u".into(),
                input: json!({}),
                agent_id: Value::Null,
            },
            None,
        )]);
        log.push(frames(2));
        let Read::Records(replay) = log.read(2, MAX_BYTES) else {
            panic!("gap")
        };
        assert_eq!(&*replay[0], r#"{"type":"frame","seq":2}"#);
        assert_eq!(replay.len(), 2);
        assert_eq!(log.read(4, MAX_BYTES), Read::Records(Vec::new()));
        assert_eq!(log.read(9, MAX_BYTES), Read::Gap { first: 1, next: 4 });

        log.push(frames(MAX_EVENTS));
        let next = MAX_EVENTS as u64 + 4;
        assert_eq!(log.read(1, MAX_BYTES), Read::Gap { first: 4, next });
        let snapshot = log.snapshot();
        assert_eq!(snapshot.open_asks.len(), 1);
        assert!(snapshot.open_asks[0].contains(&key.to_string()));

        log.push(vec![(ChatEvent::NotAnswered { ask_key: key }, None)]);
        assert!(log.snapshot().open_asks.is_empty());
    }

    #[test]
    fn bytes_stay_bounded_and_a_huge_record_keeps_only_its_identity() {
        let log = Log::new(1);
        for n in 0..12 {
            let size = if n == 11 { MAX_RECORD + 1 } else { 1 << 20 };
            log.push(vec![(ChatEvent::Frame, Some("x".repeat(size).into()))]);
        }
        let Read::Records(all) = log.read(0, usize::MAX) else {
            panic!("gap")
        };
        assert!(all.iter().map(|r| r.len()).sum::<usize>() <= MAX_BYTES);
        assert_eq!(
            all.last().map(|r| &**r),
            Some(r#"{"seq":12,"type":"frame","truncated":true}"#)
        );
    }
}
