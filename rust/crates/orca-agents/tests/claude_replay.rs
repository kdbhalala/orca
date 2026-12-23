//! Recorded sessions through the line protocol and the translator.
use orca_agents::claude::{ChatEvent, Decoder, Event, Record, Translator};
use serde_json::{Value, json};
use std::path::PathBuf;

fn wire(name: &str) -> Vec<u8> {
    let path = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../../../src/main/claude/__fixtures__")
        .join(name);
    let mut wire = Vec::new();
    for line in std::fs::read_to_string(path).unwrap().lines() {
        let row: Value = serde_json::from_str(line).unwrap();
        // Captures wrap a frame or keep it bare.
        let frame = if row["frame"].is_object() {
            &row["frame"]
        } else if row["type"].is_string() {
            &row
        } else {
            continue;
        };
        wire.extend_from_slice(frame.to_string().as_bytes());
        wire.push(b'\n');
    }
    wire
}

fn events(wire: &[u8], piece: usize) -> Vec<ChatEvent> {
    let mut decoder = Decoder::default();
    let mut translator = Translator::default();
    let mut events = Vec::new();
    for chunk in wire.chunks(piece) {
        decoder.feed(chunk, |record| {
            if let Record::Message(v) = record {
                events.extend(
                    translator
                        .translate(Event::Frame(v))
                        .into_iter()
                        .map(|e| e.0),
                );
            }
        });
    }
    events
}

/// Event counts by type, then every final text, then the turn end reasons.
fn summary(name: &str) -> (String, Vec<String>, Vec<String>) {
    let wire = wire(name);
    let all = events(&wire, usize::MAX);
    assert_eq!(all, events(&wire, 1), "{name}");
    let mut counts = std::collections::BTreeMap::new();
    let (mut texts, mut ends) = (Vec::new(), Vec::new());
    for event in &all {
        let value = serde_json::to_value(event).unwrap();
        *counts
            .entry(value["type"].as_str().unwrap().to_owned())
            .or_insert(0) += 1;
        match event {
            ChatEvent::Text { text, differs, .. } => {
                assert!(!differs, "{name}: {text}");
                texts.push(text.chars().take(24).collect());
            }
            ChatEvent::Thinking { differs, .. } => assert!(!differs, "{name}"),
            ChatEvent::TurnEnd { reason, .. } => ends.push(reason.as_str().unwrap().to_owned()),
            _ => {}
        }
    }
    let counts = counts
        .iter()
        .map(|(k, v)| format!("{k}={v}"))
        .collect::<Vec<_>>()
        .join(" ");
    (counts, texts, ends)
}

type Expected = (
    &'static str,
    &'static str,
    &'static [&'static str],
    &'static [&'static str],
);
const RECORDED: &[Expected] = &[
    (
        "adapter-capture-fold",
        "frame=17 init=1 text=1 textDelta=2 toolResult=2 toolUse=2 turnEnd=1 user=2",
        &["FIRST DONE banana"],
        &["success"],
    ),
    (
        "adapter-capture-early-steer",
        "frame=17 init=1 text=1 textDelta=2 toolResult=2 toolUse=2 turnEnd=1 user=2",
        &["FIRST DONE banana"],
        &["success"],
    ),
    (
        "adapter-capture-miss",
        "frame=20 init=2 text=2 textDelta=3 thinking=1 thinkingDelta=2 toolResult=2 toolUse=2 turnEnd=2 user=2",
        &["FIRST DONE", "FIRST DONE banana"],
        &["success", "success"],
    ),
    (
        "adapter-capture-slash-goal",
        "frame=7 init=1 text=2 thinking=1 turnEnd=1 user=3",
        &["Goal set: the user has t", "Goal set — I'll watch fo"],
        &["success"],
    ),
    (
        "hook-outcomes",
        "frame=1 text=2 turnEnd=2 user=1",
        &["Grass is green.", "I checked: grass is gree"],
        &["success", "success"],
    ),
    (
        "lifecycle-capture-auth-failed",
        "error=1 frame=6 init=1 text=1 turnEnd=1 user=1",
        &["Not logged in · Please r"],
        &["success"],
    ),
    (
        "lifecycle-capture-cancel-async",
        "frame=10 init=1 text=1 turnEnd=1 user=1",
        &["one\ntwo\nthree\nfour\nfive\n"],
        &["success"],
    ),
    (
        "lifecycle-capture-interrupt-lost",
        "frame=11 init=1 turnEnd=1 user=2",
        &[],
        &["error_during_execution"],
    ),
    (
        "rewind-hook",
        "frame=48 text=1 toolResult=1 toolUse=1 user=4",
        &["recorded row 48"],
        &[],
    ),
    ("rewind-informational", "frame=5 user=1", &[], &[]),
];

#[test]
fn recorded_sessions_give_the_same_events_in_any_piece_size() {
    for (name, counts, texts, ends) in RECORDED {
        let actual = summary(&format!("claude-{name}.jsonl"));
        assert_eq!(actual.0, *counts, "{name}");
        assert_eq!(actual.1, *texts, "{name}");
        assert_eq!(actual.2, *ends, "{name}");
    }
}

/// Compaction values come from `claude-captured-compact-frames.test-fixture.ts`.
#[test]
fn final_text_wins_and_subagents_keep_their_parent() {
    let mut translator = Translator::default();
    let mut translate = |frame: Value| {
        translator
            .translate(Event::Frame(frame))
            .into_iter()
            .map(|e| serde_json::to_value(e.0).unwrap())
            .collect::<Vec<_>>()
    };
    let parent = "toolu_parent";
    translate(json!({"type":"stream_event","parent_tool_use_id":parent,
        "event":{"type":"message_start","message":{"id":"m"}}}));
    let delta = translate(json!({"type":"stream_event","parent_tool_use_id":parent,
        "event":{"type":"content_block_delta","index":0,"delta":{"type":"text_delta","text":"draft"}}}));
    assert_eq!(delta[0]["parent"], parent);
    let last = translate(json!({"type":"assistant","parent_tool_use_id":parent,
        "message":{"id":"m","content":[{"type":"text","text":"final"}]}}));
    assert_eq!(
        last,
        [json!({"type":"text","messageId":"m","text":"final","parent":parent,"differs":true})]
    );
    let boundary = translate(json!({"type":"system","subtype":"compact_boundary",
        "compact_metadata":{"trigger":"manual","pre_tokens":13576}}));
    assert_eq!(
        boundary,
        [json!({"type":"compaction","state":"finished","trigger":"manual","preTokens":13576})]
    );
    let limit =
        translate(json!({"type":"rate_limit_event","rate_limit_info":{"status":"rejected"}}));
    assert_eq!(
        limit,
        [json!({"type":"rateLimit","info":{"status":"rejected"}})]
    );
}
