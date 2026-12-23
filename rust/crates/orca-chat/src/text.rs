//! Item keys and the size bounds of today's journal. Agent text is untrusted.
use serde_json::{Value, json};
use sha2::{Digest, Sha256};

const MAX_KEY_UNITS: usize = 1024;
pub const TOOL_OUTPUT_CAP: usize = 64 * 1024;
pub const PROMPT_TEXT: usize = 128 * 1024;
pub const OPTION_TEXT: usize = 1024;
pub const PREVIEW_TEXT: usize = 8 * 1024;
pub const FRAME_PAYLOAD: usize = 16 * 1024;
const MAX_TOOL_DETAIL: usize = 4000;

fn fnv(units: &[u16], seed: u32) -> u32 {
    units
        .iter()
        .fold(seed, |h, &u| (h ^ u32::from(u)).wrapping_mul(0x0100_0193))
}

/// One `encodeURIComponent` part of an item key (agent-session-journal-item-key.ts).
pub fn part(value: &str) -> String {
    let units: Vec<u16> = value.encode_utf16().collect();
    let bounded = if units.len() <= MAX_KEY_UNITS {
        value.to_owned()
    } else {
        let head: String = value.chars().take(20).collect();
        format!(
            "{head}~orca-oversized~{}~{:08x}{:08x}",
            units.len(),
            fnv(&units, 0x811c_9dc5),
            fnv(&units, 0x0100_0193)
        )
    };
    let mut out = String::with_capacity(bounded.len());
    for byte in bounded.bytes() {
        if byte.is_ascii_alphanumeric() || b"-_.!~*'()".contains(&byte) {
            out.push(char::from(byte));
        } else {
            out.push_str(&format!("%{byte:02X}"));
        }
    }
    out
}

pub fn claude_key(session: &str, uuid: &str) -> String {
    format!("claude:{}:{}", part(session), part(uuid))
}

pub fn orca_key(id: &str) -> String {
    format!("orca:{}", part(id))
}

fn floor(text: &str, mut at: usize) -> usize {
    at = at.min(text.len());
    while !text.is_char_boundary(at) {
        at -= 1;
    }
    at
}

fn digest(text: &str) -> String {
    Sha256::digest(text.as_bytes())
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

pub fn payload(text: &str, limit: usize) -> Value {
    let head = &text[..floor(text, limit)];
    json!({"head": head, "byteLength": text.len(), "digest": digest(text),
        "truncated": head.len() < text.len()})
}

/// A finished tool keeps the start and the end of a large output (journal-tool-output-cap.ts).
pub fn tool_output(text: &str) -> Value {
    if text.len() <= TOOL_OUTPUT_CAP {
        return payload(text, TOOL_OUTPUT_CAP);
    }
    let marker = format!(
        "\n… output truncated when saved, {} bytes in total …\n",
        text.len()
    );
    let half = (TOOL_OUTPUT_CAP - marker.len()) / 2;
    let mut tail = text.len() - half;
    while !text.is_char_boundary(tail) {
        tail += 1;
    }
    let head = format!("{}{marker}{}", &text[..floor(text, half)], &text[tail..]);
    json!({"head": head, "byteLength": text.len(), "digest": digest(text), "truncated": true})
}

/// Inline text with today's truncation marker.
pub fn inline(text: &str, limit: usize) -> String {
    if text.len() <= limit {
        return text.to_owned();
    }
    format!(
        "{}\n[Orca: output truncated — {} bytes total, digest {}]",
        &text[..floor(text, limit)],
        text.len(),
        &digest(text)[..12]
    )
}

/// The approval card's detail: the input as indented JSON, cut as today.
pub fn tool_detail(input: &Value) -> String {
    let text = match input {
        Value::Null => String::new(),
        Value::String(s) => s.clone(),
        other => serde_json::to_string_pretty(other).unwrap_or_default(),
    };
    match text.char_indices().nth(MAX_TOOL_DETAIL) {
        Some((at, _)) => format!("{}…", &text[..at]),
        None => text,
    }
}
