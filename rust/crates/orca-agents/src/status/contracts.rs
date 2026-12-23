//! Agent status contracts, field normalization, JSON limits, and freshness rules.
//!
//! Mirrors the needed parts of `src/shared/agent-status/contracts/`.

use serde::{Deserialize, Serialize};
use serde_json::Value;

use super::text::{is_ecma_whitespace, is_invisible_formatting, is_line_separator};

pub const AGENT_STATUS_MAX_FIELD_LENGTH: usize = 200;
pub const AGENT_STATUS_TOOL_INPUT_MAX_LENGTH: usize = 160;
pub const AGENT_STATUS_TOOL_NAME_MAX_LENGTH: usize = 60;
pub const AGENT_TYPE_MAX_LENGTH: usize = 40;
pub const AGENT_MODEL_MAX_LENGTH: usize = 120;
pub const AGENT_STATUS_ASSISTANT_MESSAGE_MAX_LENGTH: usize = 8000;
pub const AGENT_STATUS_BACKGROUND_COMMANDS_MAX: usize = 4;

/// Retain explicit status past this threshold so silent streams decay working dots back to idle.
pub const AGENT_STATUS_STALE_AFTER_MS: i64 = 30 * 60 * 1000;
pub const AGENT_STATUS_HYDRATE_MAX_AGE_MS: i64 = 7 * 24 * 60 * 60 * 1000;

pub const JSON_MAX_STRUCTURAL_TOKENS: usize = 4096;
pub const JSON_MAX_NESTING_DEPTH: usize = 16;

const SINGLE_LINE_FIELD_SCAN_OVERHEAD: usize = 64;
const SINGLE_LINE_FIELD_SCAN_MULTIPLIER: usize = 8;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum AgentStatusState {
    Working,
    Blocked,
    Waiting,
    Done,
}

impl AgentStatusState {
    #[must_use]
    pub fn parse(value: &str) -> Option<Self> {
        match value {
            "working" => Some(Self::Working),
            "blocked" => Some(Self::Blocked),
            "waiting" => Some(Self::Waiting),
            "done" => Some(Self::Done),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum AgentWorkingMode {
    Monitoring,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum AgentTurnOutcome {
    Success,
    Failure,
    Cancellation,
    Superseded,
    Interruption,
    Unconfirmed,
}

impl AgentTurnOutcome {
    #[must_use]
    pub fn parse(value: &str) -> Option<Self> {
        match value {
            "success" => Some(Self::Success),
            "failure" => Some(Self::Failure),
            "cancellation" => Some(Self::Cancellation),
            "superseded" => Some(Self::Superseded),
            "interruption" => Some(Self::Interruption),
            "unconfirmed" => Some(Self::Unconfirmed),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AgentMainAgentStatus {
    pub state: AgentStatusState,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub outcome: Option<AgentTurnOutcome>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub stopping: Option<bool>,
    pub state_started_at_ms: i64,
}

/// Normalized OSC 9999 / OSC 7501 projected payload.
/// Structurally omits any terminal/workspace identity fields so untrusted payloads
/// can never target another terminal or workspace.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ParsedAgentStatusPayload {
    pub state: AgentStatusState,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub working_mode: Option<AgentWorkingMode>,
    pub prompt: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub agent_type: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub tool_name: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub tool_input: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub last_assistant_message: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub last_assistant_message_is_tool_output: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub interrupted: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub session_boundary: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub turn_completed_at_ms: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub background_commands: Option<Vec<String>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub main_agent: Option<AgentMainAgentStatus>,
}

impl ParsedAgentStatusPayload {
    #[must_use]
    pub fn with_state(state: AgentStatusState) -> Self {
        Self {
            state,
            working_mode: None,
            prompt: String::new(),
            agent_type: None,
            model: None,
            tool_name: None,
            tool_input: None,
            last_assistant_message: None,
            last_assistant_message_is_tool_output: None,
            interrupted: None,
            session_boundary: None,
            turn_completed_at_ms: None,
            background_commands: None,
            main_agent: None,
        }
    }
}

/// Minimal freshness source mirroring `agent-status-freshness.ts`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FreshnessInput {
    pub state: AgentStatusState,
    pub updated_at_ms: i64,
    pub evidence_observed_at_ms: Option<i64>,
    pub mirrored_evidence_received_at_ms: Option<i64>,
    pub restored_unconfirmed: bool,
    pub structured_host_owned: bool,
}

#[must_use]
pub const fn agent_status_authority_observed_at(input: FreshnessInput) -> i64 {
    match input.evidence_observed_at_ms {
        Some(ts) => ts,
        None => input.updated_at_ms,
    }
}

#[must_use]
pub const fn agent_status_evidence_observed_at(input: FreshnessInput) -> i64 {
    match input.mirrored_evidence_received_at_ms {
        Some(ts) => ts,
        None => agent_status_authority_observed_at(input),
    }
}

#[must_use]
pub const fn is_agent_status_fresh(
    input: FreshnessInput,
    now_ms: i64,
    stale_after_ms: i64,
) -> bool {
    !input.restored_unconfirmed
        && (input.structured_host_owned
            || now_ms.saturating_sub(agent_status_evidence_observed_at(input)) <= stale_after_ms)
}

#[must_use]
pub fn is_fresh_non_done_agent_status(
    input: Option<FreshnessInput>,
    now_ms: i64,
    stale_after_ms: i64,
) -> bool {
    input.is_some_and(|entry| {
        entry.state != AgentStatusState::Done
            && is_agent_status_fresh(entry, now_ms, stale_after_ms)
    })
}

/// Byte-level structural token and nesting depth check before `serde_json::from_str`.
#[must_use]
pub fn json_structure_within_limits(json: &str) -> bool {
    json_within(json, JSON_MAX_STRUCTURAL_TOKENS, JSON_MAX_NESTING_DEPTH)
}

#[must_use]
pub fn json_within(json: &str, max_tokens: usize, max_depth: usize) -> bool {
    let bytes = json.as_bytes();
    let mut i = 0usize;
    let mut depth = 0usize;
    let mut tokens = 0usize;
    let mut in_string = false;

    while i < bytes.len() {
        let b = bytes[i];
        i += 1;
        if in_string {
            if b == b'\\' {
                i += 1;
            } else if b == b'"' {
                in_string = false;
            }
            continue;
        }
        match b {
            b'"' => in_string = true,
            b'{' | b'[' => {
                depth += 1;
                tokens += 1;
                if depth > max_depth || tokens > max_tokens {
                    return false;
                }
            }
            b'}' | b']' => {
                depth = depth.saturating_sub(1);
                tokens += 1;
                if tokens > max_tokens {
                    return false;
                }
            }
            b':' | b',' => {
                tokens += 1;
                if tokens > max_tokens {
                    return false;
                }
            }
            _ => {}
        }
    }
    true
}

/// Single-line normalization: strips control/bidi chars, folds line breaks to a single space,
/// trims ECMA whitespace, and bounds to `max_chars`.
#[must_use]
pub fn normalize_single_line_field(value: &str, max_chars: usize) -> String {
    if max_chars == 0 || value.is_empty() {
        return String::new();
    }
    let scan_limit = max_chars
        .saturating_mul(SINGLE_LINE_FIELD_SCAN_MULTIPLIER)
        .saturating_add(SINGLE_LINE_FIELD_SCAN_OVERHEAD);
    let mut out = String::with_capacity(value.len().min(max_chars));
    let mut count = 0usize;
    let mut sep_run = false;
    let mut started = false;
    let mut chars = value.chars().take(scan_limit).peekable();

    while let Some(c) = chars.next() {
        if !started && is_ecma_whitespace(c) {
            continue;
        }
        if is_line_separator(c) {
            if c == '\r' && chars.peek() == Some(&'\n') {
                let _ = chars.next();
            }
            if started && !sep_run {
                if count >= max_chars {
                    break;
                }
                out.push(' ');
                count += 1;
                sep_run = true;
            }
            continue;
        }
        if c.is_control() || is_invisible_formatting(c) || matches!(c, '\u{FFFE}' | '\u{FFFF}') {
            continue;
        }
        if count >= max_chars {
            break;
        }
        started = true;
        sep_run = false;
        out.push(c);
        count += 1;
    }

    while out.ends_with(is_ecma_whitespace) {
        out.pop();
    }
    out
}

/// Multiline normalization: strips controls (except LF/CR) and bidi chars, folds CRLF/CR/LS/PS
/// to LF, caps blank-line gaps at one blank line (`\n\n`), trims, and bounds to `max_chars`.
#[must_use]
pub fn normalize_multiline_field(value: &str, max_chars: usize) -> String {
    if max_chars == 0 || value.is_empty() {
        return String::new();
    }
    let trimmed = value.trim_matches(is_ecma_whitespace);
    let mut out = String::with_capacity(trimmed.len().min(max_chars));
    let mut count = 0usize;
    let mut newline_run = 0usize;
    let mut chars = trimmed.chars().peekable();

    while let Some(c) = chars.next() {
        if is_line_separator(c) {
            if c == '\r' && chars.peek() == Some(&'\n') {
                let _ = chars.next();
            }
            if newline_run < 2 {
                if count >= max_chars {
                    break;
                }
                out.push('\n');
                count += 1;
                newline_run += 1;
            }
            continue;
        }
        if c.is_control() || is_invisible_formatting(c) || matches!(c, '\u{FFFE}' | '\u{FFFF}') {
            continue;
        }
        if count >= max_chars {
            break;
        }
        out.push(c);
        count += 1;
        newline_run = 0;
    }
    out
}

fn normalize_optional_field(value: Option<&Value>, max_chars: usize) -> Option<String> {
    let s = value?.as_str()?;
    let norm = normalize_single_line_field(s, max_chars);
    (!norm.is_empty()).then_some(norm)
}

fn normalize_optional_multiline(value: Option<&Value>, max_chars: usize) -> Option<String> {
    let s = value?.as_str()?;
    let norm = normalize_multiline_field(s, max_chars);
    (!norm.is_empty()).then_some(norm)
}

fn normalize_main_agent(value: Option<&Value>) -> Option<AgentMainAgentStatus> {
    let obj = value?.as_object()?;
    let state = AgentStatusState::parse(obj.get("state")?.as_str()?)?;
    let started_f = obj.get("stateStartedAt")?.as_f64()?;
    if !started_f.is_finite() {
        return None;
    }
    let outcome = if state == AgentStatusState::Done {
        obj.get("outcome")
            .and_then(Value::as_str)
            .and_then(AgentTurnOutcome::parse)
    } else {
        None
    };
    let stopping = (state == AgentStatusState::Working
        && obj.get("stopping").and_then(Value::as_bool) == Some(true))
    .then_some(true);
    Some(AgentMainAgentStatus {
        state,
        outcome,
        stopping,
        state_started_at_ms: started_f as i64,
    })
}

fn normalize_background_commands(
    value: Option<&Value>,
    state: AgentStatusState,
) -> Option<Vec<String>> {
    if state != AgentStatusState::Working {
        return None;
    }
    let arr = value?.as_array()?;
    let cmds: Vec<String> = arr
        .iter()
        .take(AGENT_STATUS_BACKGROUND_COMMANDS_MAX)
        .filter_map(|item| normalize_optional_field(Some(item), AGENT_STATUS_TOOL_INPUT_MAX_LENGTH))
        .collect();
    (!cmds.is_empty()).then_some(cmds)
}

/// Normalize a deserialized JSON object into a [`ParsedAgentStatusPayload`].
#[must_use]
pub fn normalize_agent_status_value(value: &Value) -> Option<ParsedAgentStatusPayload> {
    let obj = value.as_object()?;
    let state = AgentStatusState::parse(obj.get("state")?.as_str()?)?;
    let working_mode = (state == AgentStatusState::Working
        && obj.get("workingMode").and_then(Value::as_str) == Some("monitoring"))
    .then_some(AgentWorkingMode::Monitoring);
    let prompt = obj
        .get("prompt")
        .and_then(Value::as_str)
        .map(|s| normalize_single_line_field(s, AGENT_STATUS_MAX_FIELD_LENGTH))
        .unwrap_or_default();
    let agent_type = normalize_optional_field(obj.get("agentType"), AGENT_TYPE_MAX_LENGTH);
    let model = normalize_optional_field(obj.get("model"), AGENT_MODEL_MAX_LENGTH);
    let tool_name =
        normalize_optional_field(obj.get("toolName"), AGENT_STATUS_TOOL_NAME_MAX_LENGTH);
    let tool_input =
        normalize_optional_field(obj.get("toolInput"), AGENT_STATUS_TOOL_INPUT_MAX_LENGTH);
    let last_assistant_message = normalize_optional_multiline(
        obj.get("lastAssistantMessage"),
        AGENT_STATUS_ASSISTANT_MESSAGE_MAX_LENGTH,
    );
    let last_assistant_message_is_tool_output = (obj
        .get("lastAssistantMessageIsToolOutput")
        .and_then(Value::as_bool)
        == Some(true))
    .then_some(true);
    let interrupted = (state == AgentStatusState::Done
        && obj.get("interrupted").and_then(Value::as_bool) == Some(true))
    .then_some(true);
    let session_boundary = (state == AgentStatusState::Done
        && obj.get("sessionBoundary").and_then(Value::as_bool) == Some(true))
    .then_some(true);
    let turn_completed_at_ms =
        if matches!(state, AgentStatusState::Working | AgentStatusState::Done) {
            obj.get("turnCompletedAt")
                .and_then(Value::as_f64)
                .filter(|v| v.is_finite())
                .map(|v| v as i64)
        } else {
            None
        };
    let background_commands = normalize_background_commands(obj.get("backgroundCommands"), state);
    let main_agent = normalize_main_agent(obj.get("mainAgent"));

    Some(ParsedAgentStatusPayload {
        state,
        working_mode,
        prompt,
        agent_type,
        model,
        tool_name,
        tool_input,
        last_assistant_message,
        last_assistant_message_is_tool_output,
        interrupted,
        session_boundary,
        turn_completed_at_ms,
        background_commands,
        main_agent,
    })
}

/// Parse an untrusted OSC 9999 JSON body, rejecting oversized/deeply-nested inputs.
#[must_use]
pub fn parse_agent_status_payload(json: &str) -> Option<ParsedAgentStatusPayload> {
    if !json_structure_within_limits(json) {
        return None;
    }
    let value: Value = serde_json::from_str(json).ok()?;
    normalize_agent_status_value(&value)
}
