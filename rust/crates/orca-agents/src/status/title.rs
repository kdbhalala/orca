//! Terminal title classification and stateful tracker.
//!
//! Mirrors `src/shared/agent-status/title/{agent-title-status,agent-title-core,agent-title-glyphs,agent-name-token-match,agent-title-decoration,terminal-title-wrapper-segments}.ts`
//! and `providers/{cursor,dsb,dsh,jcode,mcode,opencode,pi-compatible-synthetic-title,pi-state-title-marker,qoder}-terminal-title.ts`.
//!
//! Rust's `regex` crate does not support lookahead (`(?=...)`/`(?!...)`), so boundary checks
//! are implemented with linear-time ASCII/Unicode character scanners for speed and zero backtracking.

use std::cell::RefCell;
use std::collections::HashMap;

use super::title_providers::*;
use super::title_tokens::*;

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

/// Spinners cycle a few frames, so classification is memoized as in TypeScript.
const TITLE_MEMO_ENTRIES: usize = 64;

/// Pure title classification mirroring `computeAgentStatusFromTitle`.
#[must_use]
pub fn detect_agent_status_from_title(title: &str) -> Option<TitleAgentStatus> {
    thread_local! {
        static MEMO: RefCell<HashMap<String, Option<TitleAgentStatus>>> = RefCell::default();
    }
    MEMO.with_borrow_mut(|memo| {
        if let Some(status) = memo.get(title) {
            return *status;
        }
        let status = classify_title(title);
        if memo.len() >= TITLE_MEMO_ENTRIES {
            memo.clear();
        }
        memo.insert(title.to_owned(), status);
        status
    })
}

fn classify_title(title: &str) -> Option<TitleAgentStatus> {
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
