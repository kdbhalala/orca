//! Program Status Protocol (OSC 7501) wire grammar.
//!
//! Mirrors `src/shared/program-status/protocol.ts`.

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD;
use serde::{Deserialize, Serialize};

use super::text::is_osc_control;

pub const PROGRAM_STATUS_OSC_PREFIX: &str = "\x1b]7501;";
pub const PROGRAM_STATUS_RUNTIME_CAPABILITY: &str = "terminal.program-status.v1";

pub const PROGRAM_STATUS_STATES: &[ProgramStatusState] = &[
    ProgramStatusState::Idle,
    ProgramStatusState::Working,
    ProgramStatusState::Done,
    ProgramStatusState::Blocked,
    ProgramStatusState::Error,
];

pub const PROGRAM_STATUS_KINDS: &[ProgramStatusKind] = &[
    ProgramStatusKind::Permission,
    ProgramStatusKind::Question,
    ProgramStatusKind::Auth,
];

pub const PROGRAM_STATUS_QUERY_REPLY: &str =
    "\x1b]7501;?:states=idle,working,done,blocked,error:kinds=permission,question,auth\x1b\\";

/// Spec caps the whole sequence at 4096 bytes; `ESC ] 7501 ;` and `ESC \` take 9 bytes.
pub const PROGRAM_STATUS_MAX_BODY_BYTES: usize = 4087;
const MAX_KEY_BYTES: usize = 16;
const MAX_MSG_ENCODED: usize = 2732;
const MAX_MSG_DECODED: usize = 2048;
const MAX_TITLE_ENCODED: usize = 256;
const MAX_TITLE_DECODED: usize = 192;
const MAX_ID_LENGTH: usize = 128;
const MAX_ID_DEPTH: usize = 8;
const MAX_APP_BYTES: usize = 32;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ProgramStatusState {
    Idle,
    Working,
    Done,
    Blocked,
    Error,
}

impl ProgramStatusState {
    #[must_use]
    pub fn parse(value: &str) -> Option<Self> {
        match value {
            "idle" => Some(Self::Idle),
            "working" => Some(Self::Working),
            "done" => Some(Self::Done),
            "blocked" => Some(Self::Blocked),
            "error" => Some(Self::Error),
            _ => None,
        }
    }

    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Idle => "idle",
            Self::Working => "working",
            Self::Done => "done",
            Self::Blocked => "blocked",
            Self::Error => "error",
        }
    }

    /// Live states: the only ones whose reports may carry `progress`.
    #[must_use]
    pub const fn carries_progress(self) -> bool {
        matches!(self, Self::Working | Self::Blocked)
    }

    /// `done`/`error` outlive the program that reported them, so the user still finds the result.
    #[must_use]
    pub const fn outlives_program(self) -> bool {
        matches!(self, Self::Done | Self::Error)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ProgramStatusKind {
    Permission,
    Question,
    Auth,
}

impl ProgramStatusKind {
    #[must_use]
    pub fn parse(value: &str) -> Option<Self> {
        match value {
            "permission" => Some(Self::Permission),
            "question" => Some(Self::Question),
            "auth" => Some(Self::Auth),
            _ => None,
        }
    }

    /// Approvals and questions belong to the running turn; a sign-in or unnamed block outlives it.
    #[must_use]
    pub const fn is_turn_scoped(self) -> bool {
        matches!(self, Self::Permission | Self::Question)
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ProgramStatusReportState {
    State(ProgramStatusState),
    Clear,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProgramStatusReport {
    /// `None` addresses the root record.
    pub id: Option<String>,
    pub state: ProgramStatusReportState,
    pub kind: Option<ProgramStatusKind>,
    pub progress: Option<u8>,
    pub app: Option<String>,
    pub title: Option<String>,
    pub msg: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ProgramStatusMessage {
    Query,
    Report(ProgramStatusReport),
}

#[must_use]
pub fn is_program_status_query_body(body: &str) -> bool {
    body.trim() == "?"
}

fn is_valid_key(key: &str) -> bool {
    !key.is_empty() && key.bytes().all(|b| b.is_ascii_lowercase())
}

fn is_valid_value(value: &str) -> bool {
    value.bytes().all(|b| {
        b.is_ascii_alphanumeric() || matches!(b, b'_' | b'.' | b',' | b'+' | b'/' | b'=' | b'-')
    })
}

fn is_valid_app(app: &str) -> bool {
    !app.is_empty()
        && app
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'.' | b'+' | b'-'))
}

fn is_valid_segment(seg: &str) -> bool {
    !seg.is_empty()
        && seg.len() <= 32
        && seg
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'.' | b'+' | b'-'))
}

fn is_valid_id(id: &str) -> bool {
    if id.len() > MAX_ID_LENGTH {
        return false;
    }
    let mut count = 0usize;
    for seg in id.split('/') {
        count += 1;
        if count > MAX_ID_DEPTH || !is_valid_segment(seg) {
            return false;
        }
    }
    count > 0
}

fn parse_progress(value: &str) -> Option<u8> {
    let trimmed = value.trim_start_matches('0');
    let digits = if trimmed.is_empty() && !value.is_empty() && value.bytes().all(|b| b == b'0') {
        "0"
    } else {
        trimmed
    };
    if digits.is_empty() || digits.len() > 3 || !digits.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    let parsed: u16 = digits.parse().ok()?;
    (parsed <= 100).then_some(parsed as u8)
}

fn is_valid_base64_chars(encoded: &str) -> bool {
    let bytes = encoded.as_bytes();
    let pad_start = bytes.iter().position(|&b| b == b'=').unwrap_or(bytes.len());
    let pad_len = bytes.len() - pad_start;
    if pad_len > 2 {
        return false;
    }
    if bytes[pad_start..].iter().any(|&b| b != b'=') {
        return false;
    }
    bytes[..pad_start]
        .iter()
        .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'+' | b'/'))
}

/// Decoded single-line text, or `None` when the report must be discarded whole.
fn decode_text(encoded: &str, max_decoded: usize) -> Option<String> {
    if !is_valid_base64_chars(encoded) {
        return None;
    }
    let unpadded = encoded.trim_end_matches('=');
    if unpadded.len() % 4 == 1 {
        return None;
    }
    let pad = (4 - (unpadded.len() % 4)) % 4;
    let mut padded = String::with_capacity(unpadded.len() + pad);
    padded.push_str(unpadded);
    for _ in 0..pad {
        padded.push('=');
    }
    let bytes = STANDARD.decode(padded.as_bytes()).ok()?;
    if bytes.len() > max_decoded {
        return None;
    }
    let text = String::from_utf8(bytes).ok()?;
    if text.chars().any(is_osc_control) {
        return None;
    }
    Some(text)
}

/// Parse the body between `OSC 7501;` and ST/BEL. `None` means ignore.
#[must_use]
pub fn parse_program_status_body(body: &str) -> Option<ProgramStatusMessage> {
    if body.len() > PROGRAM_STATUS_MAX_BODY_BYTES {
        return None;
    }
    if is_program_status_query_body(body) {
        return Some(ProgramStatusMessage::Query);
    }

    let mut raw_state: Option<&str> = None;
    let mut raw_id: Option<&str> = None;
    let mut raw_kind: Option<&str> = None;
    let mut raw_progress: Option<&str> = None;
    let mut raw_app: Option<&str> = None;
    let mut msg_text: Option<String> = None;
    let mut title_text: Option<String> = None;

    for pair in body.split(':') {
        let Some((k, v)) = pair.split_once('=') else {
            continue;
        };
        let key = k.trim();
        let value = v.trim();

        // Check caps per occurrence before skipping malformed pairs: a broken cap voids the report.
        if key.len() > MAX_KEY_BYTES
            || (key == "app" && value.len() > MAX_APP_BYTES)
            || (key == "msg" && value.len() > MAX_MSG_ENCODED)
            || (key == "title" && value.len() > MAX_TITLE_ENCODED)
            || (key == "id" && !is_valid_id(value))
        {
            return None;
        }
        if !is_valid_key(key) || !is_valid_value(value) {
            continue;
        }
        match key {
            "msg" => {
                let text = decode_text(value, MAX_MSG_DECODED)?;
                msg_text = Some(text);
            }
            "title" => {
                let text = decode_text(value, MAX_TITLE_DECODED)?;
                title_text = Some(text);
            }
            "state" => raw_state = Some(value),
            "id" => raw_id = Some(value),
            "kind" => raw_kind = Some(value),
            "progress" => raw_progress = Some(value),
            "app" => raw_app = Some(value),
            _ => {}
        }
    }

    let state = match raw_state? {
        "clear" => ProgramStatusReportState::Clear,
        other => ProgramStatusReportState::State(ProgramStatusState::parse(other)?),
    };

    let kind = match (state.clone(), raw_kind) {
        (ProgramStatusReportState::State(ProgramStatusState::Blocked), Some(k)) => {
            ProgramStatusKind::parse(k)
        }
        _ => None,
    };
    let progress = match (&state, raw_progress) {
        (ProgramStatusReportState::State(s), Some(p)) if s.carries_progress() => parse_progress(p),
        _ => None,
    };
    let app = raw_app.filter(|a| is_valid_app(a)).map(str::to_owned);
    let msg = msg_text.filter(|m| !m.is_empty());
    let title = title_text.filter(|t| !t.is_empty());

    Some(ProgramStatusMessage::Report(ProgramStatusReport {
        id: raw_id.map(str::to_owned),
        state,
        kind,
        progress,
        app,
        title,
        msg,
    }))
}
