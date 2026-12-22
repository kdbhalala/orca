//! Terminal title classification and stateful tracker.
//!
//! Mirrors `src/shared/agent-status/title/{agent-title-status,agent-title-core,agent-title-glyphs,agent-name-token-match,agent-title-decoration,terminal-title-wrapper-segments}.ts`
//! and `providers/{cursor,dsb,dsh,jcode,mcode,opencode,pi-compatible-synthetic-title,pi-state-title-marker,qoder}-terminal-title.ts`.
//!
//! Rust's `regex` crate does not support lookahead (`(?=...)`/`(?!...)`), so boundary checks
//! are implemented with linear-time ASCII/Unicode character scanners for speed and zero backtracking.

use std::sync::OnceLock;

use regex::Regex;

pub const CLAUDE_IDLE: char = '\u{2733}'; // ✳
pub const GEMINI_WORKING: char = '\u{2726}'; // ✦
pub const GEMINI_SILENT_WORKING: char = '\u{23f2}'; // ⏲
pub const GEMINI_IDLE: char = '\u{25c7}'; // ◇
pub const GEMINI_PERMISSION: char = '\u{270b}'; // ✋
pub const DSH_WHALE: char = '\u{1F40B}'; // 🐋
pub const GROK_WORKING_TITLE: &str = "\u{280b} Grok";
pub const GROK_PERMISSION_TITLE: &str = "Grok - action required";
const CURSOR_NATIVE_TITLE_LOWER: &str = "cursor agent";
const WRAPPER_SEPARATOR: &str = " | ";

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum TitleAgentStatus {
    Working,
    Permission,
    Idle,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct IdleEdge {
    pub status: TitleAgentStatus,
    pub stale_working_title_clear: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TrackerEdge {
    BecameIdle { title: String, meta: IdleEdge },
    BecameWorking,
    AgentExited,
}

/// Pure, allocation-light title status tracker mirroring `createAgentStatusTracker`.
#[derive(Debug, Default)]
pub struct AgentStatusTracker {
    last_status: Option<TitleAgentStatus>,
    restorable_exit_status: Option<TitleAgentStatus>,
    program_activity: Option<TitleAgentStatus>,
    last_title: String,
}

impl AgentStatusTracker {
    #[must_use]
    pub fn new(initial_title: Option<&str>) -> Self {
        let last_status = initial_title.and_then(|t| title_turn_status(t, None));
        Self {
            last_status,
            restorable_exit_status: None,
            program_activity: None,
            last_title: initial_title.unwrap_or_default().to_owned(),
        }
    }

    #[must_use]
    pub const fn last_status(&self) -> Option<TitleAgentStatus> {
        self.last_status
    }

    #[must_use]
    pub const fn program_activity(&self) -> Option<TitleAgentStatus> {
        self.program_activity
    }

    #[must_use]
    pub fn last_title(&self) -> &str {
        &self.last_title
    }

    pub fn handle_title(&mut self, title: &str, stale_clear: bool) -> Vec<TrackerEdge> {
        self.last_title.clear();
        self.last_title.push_str(title);
        let next = self
            .program_activity
            .or_else(|| title_turn_status(title, self.last_status));
        self.transition(next, title, stale_clear)
    }

    pub fn handle_program_activity(
        &mut self,
        activity: Option<TitleAgentStatus>,
    ) -> Vec<TrackerEdge> {
        self.program_activity = activity;
        if let Some(act) = activity {
            let title = self.last_title.clone();
            self.transition(Some(act), &title, false)
        } else {
            Vec::new()
        }
    }

    pub fn seed_program_activity(&mut self, activity: Option<TitleAgentStatus>) {
        self.program_activity = activity;
        if let Some(act) = activity {
            self.last_status = Some(act);
            self.restorable_exit_status = None;
        }
    }

    pub fn seed_title(&mut self, title: &str) {
        self.last_title.clear();
        self.last_title.push_str(title);
        self.last_status = self
            .program_activity
            .or_else(|| title_turn_status(title, None));
        self.restorable_exit_status = None;
    }

    pub fn restore_last_exit(
        &mut self,
        confirmed: Option<TitleAgentStatus>,
    ) -> Option<TitleAgentStatus> {
        let restored = confirmed.or_else(|| {
            if self.last_status.is_none() {
                self.restorable_exit_status
            } else {
                None
            }
        });
        if restored.is_some() {
            self.last_status = restored;
        }
        self.restorable_exit_status = None;
        restored
    }

    pub fn forget_status(&mut self) {
        self.last_status = None;
        self.restorable_exit_status = None;
    }

    pub fn reset(&mut self) {
        self.last_status = None;
        self.restorable_exit_status = None;
        self.program_activity = None;
        self.last_title.clear();
    }

    fn transition(
        &mut self,
        new_status: Option<TitleAgentStatus>,
        title: &str,
        stale_clear: bool,
    ) -> Vec<TrackerEdge> {
        let mut edges = Vec::new();
        if new_status.is_some() {
            self.restorable_exit_status = None;
        }
        if self.last_status == Some(TitleAgentStatus::Working)
            && let Some(st) = new_status
            && st != TitleAgentStatus::Working
        {
            edges.push(TrackerEdge::BecameIdle {
                title: title.to_owned(),
                meta: IdleEdge {
                    status: st,
                    stale_working_title_clear: stale_clear,
                },
            });
        }
        if self.last_status != Some(TitleAgentStatus::Working)
            && new_status == Some(TitleAgentStatus::Working)
        {
            edges.push(TrackerEdge::BecameWorking);
        }
        // A shell title after idle/permission proves exit; during work it may be transient.
        if let Some(prev) = self.last_status
            && prev != TitleAgentStatus::Working
            && new_status.is_none()
        {
            self.restorable_exit_status = Some(prev);
            self.last_status = None;
            edges.push(TrackerEdge::AgentExited);
        }
        if let Some(st) = new_status {
            self.last_status = Some(st);
        }
        edges
    }
}

fn title_turn_status(title: &str, previous: Option<TitleAgentStatus>) -> Option<TitleAgentStatus> {
    if is_pi_maintenance(title) {
        previous.or(Some(TitleAgentStatus::Idle))
    } else {
        detect_agent_status_from_title(title)
    }
}

#[must_use]
pub const fn is_braille_spinner(c: char) -> bool {
    let cp = c as u32;
    cp >= 0x2800 && cp <= 0x28ff
}

#[must_use]
pub const fn is_quarter_circle_spinner(c: char) -> bool {
    let cp = c as u32;
    cp >= 0x25d0 && cp <= 0x25d3
}

#[must_use]
pub fn contains_braille_spinner(title: &str) -> bool {
    title.chars().any(is_braille_spinner)
}

#[must_use]
pub fn contains_quarter_circle_spinner(title: &str) -> bool {
    title.chars().any(is_quarter_circle_spinner)
}

#[must_use]
pub fn contains_agent_spinner_glyph(title: &str) -> bool {
    title
        .chars()
        .any(|c| is_braille_spinner(c) || is_quarter_circle_spinner(c))
}

#[must_use]
pub fn wrapper_title_segments(title: &str) -> Vec<&str> {
    let mut segments = vec![title];
    let mut start = 0usize;
    while let Some(rel) = title[start..].find(WRAPPER_SEPARATOR) {
        let sep_end = start + rel + WRAPPER_SEPARATOR.len();
        let wrapped = title[sep_end..].trim();
        if !wrapped.is_empty() && !segments.contains(&wrapped) {
            segments.push(wrapped);
        }
        start = sep_end;
    }
    segments
}

/// Token boundary matching `[^\w./\\-]` in TS regexes.
fn is_path_word_char(c: char) -> bool {
    c.is_ascii_alphanumeric() || matches!(c, '_' | '.' | '/' | '\\' | '-')
}

fn is_word_or_hyphen(c: char) -> bool {
    c.is_ascii_alphanumeric() || matches!(c, '_' | '-')
}

const WIN_EXTS: &[&str] = &[".exe", ".cmd", ".bat", ".ps1"];

/// Case-insensitive whole-token match allowing optional Windows executable suffixes.
fn contains_agent_token(haystack: &str, token_lower: &str) -> bool {
    let bytes = haystack.as_bytes();
    let needle = token_lower.as_bytes();
    if needle.is_empty() || needle.len() > bytes.len() {
        return false;
    }
    let mut i = 0usize;
    while i + needle.len() <= bytes.len() {
        if bytes[i..i + needle.len()].eq_ignore_ascii_case(needle) {
            let before_ok = i == 0
                || haystack[..i]
                    .chars()
                    .next_back()
                    .is_none_or(|c| !is_path_word_char(c));
            if before_ok {
                let mut after_idx = i + needle.len();
                for ext in WIN_EXTS {
                    let eb = ext.as_bytes();
                    if after_idx + eb.len() <= bytes.len()
                        && bytes[after_idx..after_idx + eb.len()].eq_ignore_ascii_case(eb)
                    {
                        after_idx += eb.len();
                        break;
                    }
                }
                let after_ok = after_idx == bytes.len()
                    || haystack[after_idx..]
                        .chars()
                        .next()
                        .is_none_or(|c| !is_path_word_char(c));
                if after_ok {
                    return true;
                }
            }
        }
        let ch = haystack[i..].chars().next().map_or(1, char::len_utf8);
        i += ch;
    }
    false
}

/// Strict token match without Windows executable suffixes (for `droid`, `hermes`, `agy`).
fn contains_strict_token(haystack: &str, token_lower: &str) -> bool {
    let bytes = haystack.as_bytes();
    let needle = token_lower.as_bytes();
    if needle.is_empty() || needle.len() > bytes.len() {
        return false;
    }
    let mut i = 0usize;
    while i + needle.len() <= bytes.len() {
        if bytes[i..i + needle.len()].eq_ignore_ascii_case(needle) {
            let before_ok = i == 0
                || haystack[..i]
                    .chars()
                    .next_back()
                    .is_none_or(|c| !is_path_word_char(c));
            let after_idx = i + needle.len();
            let after_ok = after_idx == bytes.len()
                || haystack[after_idx..]
                    .chars()
                    .next()
                    .is_none_or(|c| !is_path_word_char(c));
            if before_ok && after_ok {
                return true;
            }
        }
        let ch = haystack[i..].chars().next().map_or(1, char::len_utf8);
        i += ch;
    }
    false
}

fn contains_keyword(haystack: &str, keywords: &[&str]) -> bool {
    let bytes = haystack.as_bytes();
    let mut i = 0usize;
    while i < bytes.len() {
        for kw in keywords {
            let kb = kw.as_bytes();
            if i + kb.len() <= bytes.len() && bytes[i..i + kb.len()].eq_ignore_ascii_case(kb) {
                let before_ok = i == 0
                    || haystack[..i]
                        .chars()
                        .next_back()
                        .is_none_or(|c| !is_path_word_char(c));
                let after_idx = i + kb.len();
                let after_ok = after_idx == bytes.len()
                    || haystack[after_idx..]
                        .chars()
                        .next()
                        .is_none_or(|c| !is_word_or_hyphen(c));
                if before_ok && after_ok {
                    return true;
                }
            }
        }
        let ch = haystack[i..].chars().next().map_or(1, char::len_utf8);
        i += ch;
    }
    false
}

fn has_permission_suffix(segment: &str) -> bool {
    let trimmed = segment
        .trim_end()
        .strip_suffix(']')
        .unwrap_or(segment.trim_end());
    let lower = trimmed.to_ascii_lowercase();
    for suffix in ["action required", "permission", "waiting"] {
        if let Some(prefix) = lower.strip_suffix(suffix) {
            if prefix.is_empty()
                || prefix
                    .chars()
                    .next_back()
                    .is_none_or(|c| !is_path_word_char(c))
            {
                return true;
            }
        }
    }
    false
}

const LEGACY_AGENT_NAMES: &[&str] = &[
    "claude",
    "openclaude",
    "codex",
    "copilot",
    "cursor",
    "gemini",
    "antigravity",
    "opencode",
    "opencode2",
    "mimo",
    "minimax code",
    "openclaw",
    "aider",
    "grok",
    "devin",
    "zcode",
    "jcode",
];

fn contains_legacy_agent_name(title: &str) -> bool {
    LEGACY_AGENT_NAMES
        .iter()
        .any(|name| contains_agent_token(title, name))
}

fn is_dsh_terminal_title(title: &str) -> bool {
    title.contains(DSH_WHALE)
}

fn is_claude_management_title(title: &str) -> bool {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| {
        Regex::new(r#"(?i)^\s*(?:"(?:.*[\\/])?claude(?:\.(?:exe|cmd|bat|ps1))?"|'(?:.*[\\/])?claude(?:\.(?:exe|cmd|bat|ps1))?'|(?:.*[\\/])?claude(?:\.(?:exe|cmd|bat|ps1))?)\s+agents\s*$"#)
            .expect("valid claude management regex")
    })
    .is_match(title)
}

fn is_gemini_glyph(c: char) -> bool {
    matches!(
        c,
        GEMINI_PERMISSION | GEMINI_WORKING | GEMINI_SILENT_WORKING | GEMINI_IDLE
    )
}

fn leading_gemini_glyph_status(title: &str) -> Option<TitleAgentStatus> {
    let glyph = if let Some(c) = title
        .trim_start()
        .chars()
        .next()
        .filter(|&c| is_gemini_glyph(c))
    {
        Some(c)
    } else if let Some(pos) = title.find(" | ") {
        title[pos + 3..]
            .trim_start()
            .chars()
            .next()
            .filter(|&c| is_gemini_glyph(c))
    } else {
        let mut found = None;
        let mut chars = title.char_indices().peekable();
        while let Some((idx, c)) = chars.next() {
            if matches!(c, '"' | '\'') || c.is_whitespace() {
                let rest = &title[idx + c.len_utf8()..];
                if let Some(g) = rest.chars().next().filter(|&g| is_gemini_glyph(g))
                    && rest[g.len_utf8()..].starts_with("  ")
                {
                    found = Some(g);
                    break;
                }
            }
        }
        found
    }?;
    Some(match glyph {
        GEMINI_PERMISSION => TitleAgentStatus::Permission,
        GEMINI_IDLE => TitleAgentStatus::Idle,
        _ => TitleAgentStatus::Working,
    })
}

fn dsb_working_title(title: &str) -> bool {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| {
        Regex::new(r"(?i)^(?:\u{26A0} Action Required - )?[\u{2800}-\u{28ff}]+\s+-\s+[\s\S]+?\s-\s+deepseek build$")
            .expect("valid dsb regex")
    })
    .is_match(title)
}

fn deepseek_build_title_status(title: &str) -> Option<TitleAgentStatus> {
    let trimmed = title.trim();
    let segments = wrapper_title_segments(trimmed);
    let native_prefixes = [
        "\u{2733} ",
        ". ",
        "* ",
        "\u{25c7}",
        "\u{270b}",
        "\u{23f2}",
        "\u{2726}",
    ];
    if segments
        .iter()
        .any(|s| is_dsh_terminal_title(s) || native_prefixes.iter().any(|p| s.starts_with(p)))
    {
        return None;
    }
    let is_dsb = segments.iter().any(|s| {
        let lower = s.to_ascii_lowercase();
        (lower == "deepseek build" || lower.ends_with(" - deepseek build"))
            && (!contains_agent_spinner_glyph(s) || dsb_working_title(s))
    });
    if !is_dsb {
        return None;
    }
    if segments
        .iter()
        .any(|s| s.starts_with("\u{26A0} Action Required - "))
    {
        return Some(TitleAgentStatus::Permission);
    }
    Some(if segments.iter().any(|s| dsb_working_title(s)) {
        TitleAgentStatus::Working
    } else {
        TitleAgentStatus::Idle
    })
}

fn is_qoder_terminal_title(title: &str) -> bool {
    if is_dsh_terminal_title(title) {
        return false;
    }
    let trimmed = title.trim();
    static LABEL_RE: OnceLock<Regex> = OnceLock::new();
    if LABEL_RE
        .get_or_init(|| {
            Regex::new(r"^(?:[\u{2726}\u{25C7}\u{25B2}] )?Qoder CLI(?: CN)?(?: \(.*\))?$")
                .expect("valid qoder label regex")
        })
        .is_match(trimmed)
    {
        return true;
    }
    let mut chars = trimmed.chars();
    let Some(first) = chars.next() else {
        return false;
    };
    if !matches!(first, '\u{2726}' | '\u{25C7}' | '\u{25B2}') {
        return false;
    }
    let rest = chars.as_str();
    if !rest.starts_with(' ') || rest.starts_with("  ") {
        return false;
    }
    let body = &rest[1..];
    if let Some((_left, right)) = body.split_once(" | ") {
        !right.is_empty() && !right.contains('|')
    } else {
        false
    }
}

fn qoder_title_status(title: &str) -> Option<TitleAgentStatus> {
    if !is_qoder_terminal_title(title) {
        return None;
    }
    let glyph = title.trim_start().chars().next()?;
    Some(match glyph {
        '\u{2726}' => TitleAgentStatus::Working,
        '\u{25B2}' => TitleAgentStatus::Permission,
        _ => TitleAgentStatus::Idle,
    })
}

fn cursor_title_status(title: &str) -> Option<TitleAgentStatus> {
    static RE: OnceLock<Regex> = OnceLock::new();
    let caps = RE
        .get_or_init(|| {
            Regex::new(r"\s-\s(\u{23F3} Working(?: [.\u{B7}]{3})?|\u{2328}\u{FE0F}? Running shell command|\u{1F9ED} Planning|\u{1F4CB} Queued|\u{2753} Waiting for you|\u{1F510} Waiting for confirmation|\u{2705} Ready)(?: \(.*\))?$")
                .expect("valid cursor regex")
        })
        .captures(title.trim())?;
    let first = caps.get(1)?.as_str().chars().next()?;
    Some(match first {
        '\u{23F3}' | '\u{2328}' | '\u{1F9ED}' | '\u{1F4CB}' => TitleAgentStatus::Working,
        '\u{2753}' | '\u{1F510}' => TitleAgentStatus::Permission,
        '\u{2705}' => TitleAgentStatus::Idle,
        _ => return None,
    })
}

fn mcode_title_status(title: &str) -> Option<TitleAgentStatus> {
    let parts: Vec<&str> = title.trim().split(" | ").collect();
    if parts.len() < 3 || parts.last() != Some(&"MCode") {
        return None;
    }
    match parts[0] {
        "Ready" | "Done" | "Failed" | "Stopped" | "Error" => Some(TitleAgentStatus::Idle),
        "Working" => Some(TitleAgentStatus::Working),
        "Needs approval" | "Needs input" | "Needs login" => Some(TitleAgentStatus::Permission),
        _ => None,
    }
}

fn grok_frame_title_status(title: &str) -> Option<TitleAgentStatus> {
    if title == GROK_PERMISSION_TITLE {
        return Some(TitleAgentStatus::Permission);
    }
    if title == GROK_WORKING_TITLE {
        return Some(TitleAgentStatus::Working);
    }
    static RE: OnceLock<Regex> = OnceLock::new();
    let caps = RE
        .get_or_init(|| {
            Regex::new(r"(?i)^(?P<action>[!\u{26a0}] Action required\s+-\s+)?(?:[\u{2800}-\u{28FF}]+|[|/\\-])\s+-\s+[\s\S]+?\s-\s+grok\s*$")
                .expect("valid grok regex")
        })
        .captures(title)?;
    Some(if caps.name("action").is_some() {
        TitleAgentStatus::Permission
    } else {
        TitleAgentStatus::Working
    })
}

fn is_opencode_native_title(title: &str) -> bool {
    let trimmed = title.trim_start();
    let check_after_header = |s: &str| -> bool {
        let rest = if let Some(r) = s.strip_prefix("OC") {
            r
        } else {
            let mut chars = s.chars();
            let Some(first) = chars.next() else {
                return false;
            };
            if first != '\u{25A3}' && !is_braille_spinner(first) {
                return false;
            }
            let Some(r) = chars.as_str().strip_prefix(" OC") else {
                return false;
            };
            r
        };
        let Some(after_pipe) = rest.strip_prefix(" |") else {
            return false;
        };
        let mut ws_seen = false;
        for c in after_pipe.chars() {
            if c == ' ' || c == '\t' {
                ws_seen = true;
            } else {
                return ws_seen;
            }
        }
        false
    };
    if check_after_header(trimmed) {
        return true;
    }
    if let Some((prefix, rest)) = trimmed.split_once(" | ") {
        let first = prefix.chars().next();
        if !prefix.is_empty()
            && !prefix.contains('|')
            && first.is_some_and(|c| c != '\u{25A3}' && !is_braille_spinner(c))
        {
            return check_after_header(rest);
        }
    }
    false
}

fn is_pi_maintenance(title: &str) -> bool {
    static RE: OnceLock<Regex> = OnceLock::new();
    title.contains(" ~ ")
        && RE
            .get_or_init(|| {
                Regex::new(r"^\s*[\u{2800}-\u{28ff}] (\u{03C0}|Pi|OMP) ~ ")
                    .expect("valid pi maintenance regex")
            })
            .is_match(title)
}

fn pi_state_title_status(title: &str) -> Option<TitleAgentStatus> {
    static RE: OnceLock<Regex> = OnceLock::new();
    let caps = RE
        .get_or_init(|| {
            Regex::new(r"(?:^|[\s|])(\u{03C0}|Pi|OMP)[ \t]+([:!>])(?:\s|$)")
                .expect("valid pi state regex")
        })
        .captures(title)?;
    match caps.get(2)?.as_str() {
        ":" => Some(TitleAgentStatus::Working),
        "!" => Some(TitleAgentStatus::Permission),
        ">" => Some(TitleAgentStatus::Idle),
        _ => None,
    }
}

fn is_legacy_pi_compatible_title(title: &str) -> bool {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| {
        Regex::new(r"^\s*(?:[\u{2800}-\u{28ff}]\s+)?\u{03C0}(?:\s*[-:]|\s)\s*.*$")
            .expect("valid legacy pi regex")
    })
    .is_match(title)
}

fn pi_compatible_synthetic_status(title: &str) -> Option<TitleAgentStatus> {
    static RE: OnceLock<Regex> = OnceLock::new();
    if !RE
        .get_or_init(|| {
            Regex::new(
                r"(?i)^\s*(?:[\u{2800}-\u{28ff}]\s+)?(pi|omp)(?:\s+-\s+action required|\s+(?:ready|idle|done))?\s*$",
            )
            .expect("valid pi synthetic regex")
        })
        .is_match(title)
    {
        return None;
    }
    if contains_braille_spinner(title) {
        return Some(TitleAgentStatus::Working);
    }
    let lower = title.to_ascii_lowercase();
    if lower.contains("action required")
        || lower.contains("permission")
        || lower.contains("waiting")
    {
        return Some(TitleAgentStatus::Permission);
    }
    Some(TitleAgentStatus::Idle)
}

fn pi_compatible_separator_status(title: &str) -> Option<TitleAgentStatus> {
    if let Some(st) = pi_state_title_status(title) {
        return Some(st);
    }
    if contains_braille_spinner(title) {
        return None;
    }
    static RE: OnceLock<Regex> = OnceLock::new();
    let caps = RE
        .get_or_init(|| {
            Regex::new(r"^\s*(?:\u{03C0}|Pi|OMP)(?::|\s+([!>:\-]))(?:\s|$)")
                .expect("valid pi separator regex")
        })
        .captures(title)?;
    if pi_compatible_synthetic_status(title) == Some(TitleAgentStatus::Permission) {
        return Some(TitleAgentStatus::Permission);
    }
    Some(if caps.get(1).is_some_and(|m| m.as_str() == "!") {
        TitleAgentStatus::Permission
    } else {
        TitleAgentStatus::Idle
    })
}

fn is_jcode_identity_title(title: &str) -> bool {
    if title.is_empty()
        || !title.to_ascii_lowercase().contains("jcode")
        || title.trim_start().starts_with(CLAUDE_IDLE)
    {
        return false;
    }
    // Strip leading emoji/pictographs and trailing ` · +N -M` / ` · work ~Xs` / ` · working`
    static ID_RE: OnceLock<Regex> = OnceLock::new();
    let stripped = strip_jcode_status(title);
    ID_RE
        .get_or_init(|| {
            Regex::new(r"(?i)^jcode(?:(?:\/[\w-]+)?\s+[^\s\u{00B7}]+)?$").expect("valid jcode id")
        })
        .is_match(stripped.trim())
}

fn strip_jcode_status(title: &str) -> String {
    let mut s = title.trim_start();
    // Skip leading non-ASCII pictographs and variation selectors/ZWJ
    while let Some(c) = s.chars().next() {
        if !c.is_ascii() && (c as u32 >= 0x2000) && c != CLAUDE_IDLE {
            s = &s[c.len_utf8()..];
        } else {
            break;
        }
    }
    let s = s.trim_start();
    let parts: Vec<&str> = s.split(" \u{00B7} ").collect();
    let mut kept = Vec::new();
    for (idx, part) in parts.iter().enumerate() {
        if idx > 0 {
            let p = part.trim();
            if p == "working"
                || p.starts_with("work ~")
                || p.starts_with("last ~")
                || (p.starts_with('+') && p.contains(" -"))
            {
                continue;
            }
        }
        kept.push(*part);
    }
    kept.join(" \u{00B7} ")
}

fn has_permission_title_segment(title: &str) -> bool {
    wrapper_title_segments(title).into_iter().any(|segment| {
        !contains_strict_token(segment, "agy")
            && !contains_agent_token(segment, "antigravity")
            && (contains_legacy_agent_name(segment)
                || contains_strict_token(segment, "droid")
                || contains_strict_token(segment, "hermes"))
            && has_permission_suffix(segment)
    })
}

/// Pure title classification mirroring `computeAgentStatusFromTitle`.
#[must_use]
pub fn detect_agent_status_from_title(title: &str) -> Option<TitleAgentStatus> {
    if let Some(st) = deepseek_build_title_status(title)
        .or_else(|| qoder_title_status(title))
        .or_else(|| cursor_title_status(title))
        .or_else(|| mcode_title_status(title))
        .or_else(|| grok_frame_title_status(title))
    {
        return Some(st);
    }
    if title.is_empty() || is_claude_management_title(title) {
        return None;
    }
    if title.trim().eq_ignore_ascii_case(CURSOR_NATIVE_TITLE_LOWER) {
        return None;
    }
    if is_opencode_native_title(title) {
        return Some(if contains_agent_spinner_glyph(title) {
            TitleAgentStatus::Working
        } else {
            TitleAgentStatus::Idle
        });
    }
    if let Some(st) = pi_state_title_status(title) {
        return Some(st);
    }
    if !is_dsh_terminal_title(title)
        && let Some(st) = leading_gemini_glyph_status(title)
    {
        return Some(st);
    }
    if let Some(st) = pi_compatible_synthetic_status(title) {
        return Some(st);
    }
    if title.starts_with("\u{2733} ") || title == "\u{2733}" {
        return Some(TitleAgentStatus::Idle);
    }
    if is_jcode_identity_title(title) {
        return Some(TitleAgentStatus::Idle);
    }
    if let Some(st) = pi_compatible_separator_status(title) {
        return Some(st);
    }
    if is_legacy_pi_compatible_title(title) && !contains_braille_spinner(title) {
        return Some(TitleAgentStatus::Idle);
    }
    if contains_agent_spinner_glyph(title) {
        return Some(TitleAgentStatus::Working);
    }
    let has_droid = contains_strict_token(title, "droid");
    let has_hermes = contains_strict_token(title, "hermes");
    let has_agy = contains_strict_token(title, "agy");
    let has_legacy = contains_legacy_agent_name(title);
    if !has_legacy && !has_droid && !has_hermes && !has_agy {
        return None;
    }
    if has_permission_title_segment(title) {
        return Some(TitleAgentStatus::Permission);
    }
    if contains_keyword(title, &["ready", "idle", "done"]) {
        return Some(TitleAgentStatus::Idle);
    }
    if contains_keyword(title, &["working", "thinking", "running"]) {
        return Some(TitleAgentStatus::Working);
    }
    if title.starts_with(". ") {
        return Some(TitleAgentStatus::Working);
    }
    if title.starts_with("* ") {
        return Some(TitleAgentStatus::Idle);
    }
    // Droid hooks own completion; name-only titles cannot end a still-sleeping execute tool.
    if has_droid && !has_legacy {
        return None;
    }
    Some(TitleAgentStatus::Idle)
}
