//! Unified per-terminal status state machine consuming `orca_terminal::OscEvent` directly.
//!
//! No double scanning of the PTY byte stream: callers feed events already produced by
//! `orca_terminal::OscScanner`.

use orca_terminal::OscEvent;

use crate::hooks::{HookEvent, HookPane, HookResult};

use super::contracts::{
    AGENT_STATUS_STALE_AFTER_MS, AgentStatusState, AgentTurnOutcome, ParsedAgentStatusPayload,
    parse_agent_status_payload,
};
use super::facet::ProgramStatusFacet;
use super::lifecycle::{
    AgentPhase, AgentTransition, VerdictDisplayMark, VerdictSource, agent_verdict_display_mark,
    hook_row_agent_phase, hook_row_transition, next_agent_phase,
};
use super::projector::ProgramStatusProjector;
use super::protocol::{ProgramStatusKind, ProgramStatusState};
use super::text::{is_invisible_formatting, sanitize_single_line};
use super::title::{
    AgentStatusTracker, TitleAgentStatus, TrackerEdge, detect_agent_status_from_title,
};

const MAX_DISPLAY_TITLE_CHARS: usize = 120;
const MAX_AGENT_LABEL_CHARS: usize = 40;
const MAX_MESSAGE_CHARS: usize = 200;
/// Titles are classified before display truncation: some agent markers sit at the end.
const MAX_CLASSIFIED_TITLE_CHARS: usize = 1024;
/// A repeated non-done report is re-emitted this often so the consumer's freshness deadline moves.
const FRESHNESS_REFRESH_MS: i64 = 60_000;
/// Long tool calls are hook-silent; only sustained disagreement lets terminal reports take over.
const HOOK_SILENCE_BEFORE_PROGRAM_STATUS_MS: i64 = 2 * 60 * 1000;

/// Aggregated status state suitable for sidebar rows, tabs, status bar, and notifications.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum TerminalDisplayStatus {
    #[default]
    Idle,
    Working,
    NeedsAttention,
    Failed,
}

impl TerminalDisplayStatus {
    #[must_use]
    pub const fn is_working(self) -> bool {
        matches!(self, Self::Working)
    }

    #[must_use]
    pub const fn has_activity(self) -> bool {
        !matches!(self, Self::Idle)
    }

    /// Combines multiple terminals in one workspace into a single workspace dot.
    /// Precedence: `NeedsAttention` > `Working` > `Failed` > `Idle`.
    #[must_use]
    pub const fn merge(self, other: Self) -> Self {
        match (self, other) {
            (Self::NeedsAttention, _) | (_, Self::NeedsAttention) => Self::NeedsAttention,
            (Self::Working, _) | (_, Self::Working) => Self::Working,
            (Self::Failed, _) | (_, Self::Failed) => Self::Failed,
            (Self::Idle, Self::Idle) => Self::Idle,
        }
    }
}

/// Event emitted to the workbench when a terminal's status changes meaningfully.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TerminalStatusUpdate {
    pub display_changed: bool,
    pub transition: Option<AgentTransition>,
    pub state: Option<AgentStatusState>,
    pub outcome: Option<AgentTurnOutcome>,
    pub agent_label: String,
    pub title: String,
    pub message: String,
    pub tool_name: String,
    pub tool_input: String,
    pub state_started_at_ms: i64,
    pub cleared: bool,
    /// Status after this update.
    pub display: TerminalDisplayStatus,
    /// When `display` decays as stale; `None` for done and title-derived states.
    pub fresh_deadline_ms: Option<i64>,
    /// The pane is gone, so its unread mark goes too.
    pub pane_closed: bool,
    /// A sign-in block that may clear itself (token refresh).
    pub transient_auth_block: bool,
    /// Same state reported again; only the freshness deadline moved.
    pub refreshed: bool,
}

impl TerminalStatusUpdate {
    #[must_use]
    pub fn is_noop(&self) -> bool {
        !self.display_changed && self.transition.is_none() && !self.cleared && !self.refreshed
    }
}

/// Current snapshot for a single terminal.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct TerminalStatusSnapshot {
    pub display: TerminalDisplayStatus,
    pub phase: Option<AgentPhase>,
    pub state: Option<AgentStatusState>,
    pub outcome: Option<AgentTurnOutcome>,
    pub agent_type: Option<String>,
    pub title: String,
    pub message: String,
    pub tool_name: String,
    pub tool_input: String,
    pub state_started_at_ms: i64,
    pub updated_at_ms: i64,
    pub has_active_program: bool,
    pub facet: Option<ProgramStatusFacet>,
}

/// Stateful processor for one local terminal. Zero IO, explicit clock (`now_ms`).
#[derive(Debug)]
pub struct TerminalStatusMachine {
    projector: ProgramStatusProjector,
    tracker: AgentStatusTracker,
    phase: AgentPhase,
    display: TerminalDisplayStatus,
    explicit_state: Option<AgentStatusState>,
    outcome: Option<AgentTurnOutcome>,
    agent_type: Option<String>,
    title: String,
    message: String,
    tool_name: String,
    tool_input: String,
    state_started_at_ms: i64,
    updated_at_ms: i64,
    has_active_program: bool,
    /// An OSC 9999/7501 report owns the status, so title heuristics stay quiet.
    payload_owned: bool,
    refreshed_at_ms: i64,
    hooks: HookPane,
    /// When the last hook set the row; `None` once terminal evidence owns it.
    hook_at_ms: Option<i64>,
    /// When the terminal's reports last turned to `working`.
    program_working_since_ms: Option<i64>,
    program_state: Option<AgentStatusState>,
}

impl Default for TerminalStatusMachine {
    fn default() -> Self {
        Self::new()
    }
}

impl TerminalStatusMachine {
    #[must_use]
    pub fn new() -> Self {
        Self {
            projector: ProgramStatusProjector::new(),
            tracker: AgentStatusTracker::new(None),
            phase: AgentPhase::Rest,
            display: TerminalDisplayStatus::Idle,
            explicit_state: None,
            outcome: None,
            agent_type: None,
            title: String::new(),
            message: String::new(),
            tool_name: String::new(),
            tool_input: String::new(),
            state_started_at_ms: 0,
            updated_at_ms: 0,
            has_active_program: false,
            payload_owned: false,
            refreshed_at_ms: 0,
            hooks: HookPane::default(),
            hook_at_ms: None,
            program_working_since_ms: None,
            program_state: None,
        }
    }

    /// Whether this terminal's agent reports through hooks.
    #[must_use]
    pub const fn hooks_seen(&self) -> bool {
        self.hooks.seen()
    }

    #[must_use]
    pub fn snapshot(&self) -> TerminalStatusSnapshot {
        TerminalStatusSnapshot {
            display: self.display,
            phase: (self.phase != AgentPhase::Rest).then_some(self.phase),
            state: self.explicit_state,
            outcome: self.outcome,
            agent_type: self.agent_type.clone(),
            title: self.title.clone(),
            message: self.message.clone(),
            tool_name: self.tool_name.clone(),
            tool_input: self.tool_input.clone(),
            state_started_at_ms: self.state_started_at_ms,
            updated_at_ms: self.updated_at_ms,
            has_active_program: self.has_active_program,
            facet: self.projector.last_facet().cloned(),
        }
    }

    #[must_use]
    pub const fn display_status(&self) -> TerminalDisplayStatus {
        self.display
    }

    #[must_use]
    pub const fn phase(&self) -> AgentPhase {
        self.phase
    }

    /// When an explicit non-done report decays as stale.
    #[must_use]
    pub fn next_freshness_deadline_ms(&self) -> Option<i64> {
        let state = self.explicit_state?;
        (self.payload_owned && state != AgentStatusState::Done).then(|| {
            self.updated_at_ms
                .saturating_add(AGENT_STATUS_STALE_AFTER_MS)
        })
    }

    /// Clears all state (shell exit, agent exit, tab close, or workspace removal).
    pub fn clear(&mut self) -> TerminalStatusUpdate {
        let had_state = self.display != TerminalDisplayStatus::Idle
            || self.phase != AgentPhase::Rest
            || self.explicit_state.is_some()
            || self.has_active_program;
        self.projector.reset();
        self.tracker.reset();
        self.phase = AgentPhase::Rest;
        self.display = TerminalDisplayStatus::Idle;
        self.explicit_state = None;
        self.outcome = None;
        self.agent_type = None;
        self.message.clear();
        self.tool_name.clear();
        self.tool_input.clear();
        self.state_started_at_ms = 0;
        self.updated_at_ms = 0;
        self.has_active_program = false;
        self.payload_owned = false;
        self.refreshed_at_ms = 0;
        self.hook_at_ms = None;
        self.program_working_since_ms = None;
        self.program_state = None;
        // A late hook from the agent that left must not bring the row back.
        self.hooks.end();
        TerminalStatusUpdate {
            display_changed: had_state,
            transition: None,
            state: None,
            outcome: None,
            state_started_at_ms: 0,
            cleared: had_state,
            ..self.noop_update()
        }
    }

    /// Processes a single event already extracted by `orca_terminal::OscScanner`.
    pub fn handle_osc_event(&mut self, event: &OscEvent, now_ms: i64) -> TerminalStatusUpdate {
        let update = self.apply_osc_event(event, now_ms);
        self.describe(update)
    }

    /// Applies one hook event. Hooks outrank terminal evidence.
    pub fn handle_hook_event(&mut self, event: &HookEvent, now_ms: i64) -> TerminalStatusUpdate {
        let update = match self.hooks.apply(event, now_ms) {
            HookResult::Ignored => self.noop_update(),
            HookResult::Ended => self.clear(),
            HookResult::Status(payload) => {
                // The hook payload is the whole row, so nothing older survives it.
                self.tool_name.clear();
                self.tool_input.clear();
                self.message.clear();
                self.hook_at_ms = Some(now_ms);
                self.apply_explicit_payload(*payload, now_ms)
            }
        };
        self.describe(update)
    }

    fn describe(&mut self, mut update: TerminalStatusUpdate) -> TerminalStatusUpdate {
        if update.transition.is_some() {
            update.agent_label = self.agent_label();
            update.title.clone_from(&self.title);
            update.message.clone_from(&self.message);
            update.tool_name.clone_from(&self.tool_name);
            update.tool_input.clone_from(&self.tool_input);
        }
        update.display = self.display;
        update.fresh_deadline_ms = self.next_freshness_deadline_ms();
        update.transient_auth_block = self.projector.last_facet().is_some_and(|f| {
            f.state == ProgramStatusState::Blocked && f.kind == Some(ProgramStatusKind::Auth)
        });
        update
    }

    fn apply_osc_event(&mut self, event: &OscEvent, now_ms: i64) -> TerminalStatusUpdate {
        match event {
            OscEvent::Title(raw) => {
                // Spacing is significant to the classifier, so only strip and bound here.
                let classified: String = raw
                    .chars()
                    .filter(|&c| !c.is_control() && !is_invisible_formatting(c))
                    .take(MAX_CLASSIFIED_TITLE_CHARS)
                    .collect();
                self.title = sanitize_single_line(raw, MAX_DISPLAY_TITLE_CHARS);
                self.handle_title(&classified, now_ms)
            }
            OscEvent::AgentStatus(raw) => {
                let Ok(text) = std::str::from_utf8(raw) else {
                    return self.noop_update();
                };
                let Some(payload) = parse_agent_status_payload(text) else {
                    return self.noop_update();
                };
                self.apply_terminal_payload(payload, now_ms)
            }
            OscEvent::ProgramStatus(raw) => {
                let Ok(text) = std::str::from_utf8(raw) else {
                    return self.noop_update();
                };
                let update = self.projector.on_program_status_body(text, 0, now_ms);
                self.apply_program_update(update, now_ms)
            }
            OscEvent::PromptStart => {
                self.hooks.end();
                self.hook_at_ms = None;
                let update = self.projector.on_prompt_start(0, now_ms);
                let mut res = self.apply_program_update(update, now_ms);
                // The shell is back at its prompt, so an unfinished turn has no agent behind it.
                if self.phase != AgentPhase::Done && self.display != TerminalDisplayStatus::Idle {
                    let cleared = self.clear();
                    res.display_changed |= cleared.display_changed;
                    res.cleared |= cleared.cleared;
                }
                res
            }
            OscEvent::FullReset => {
                let update = self.projector.on_full_reset(0, now_ms);
                self.apply_program_update(update, now_ms)
            }
            OscEvent::Cwd(_)
            | OscEvent::CommandStart
            | OscEvent::CommandFinished(_)
            | OscEvent::ShellReady => self.noop_update(),
        }
    }

    fn apply_program_update(
        &mut self,
        update: super::projector::ProgramStatusUpdate,
        now_ms: i64,
    ) -> TerminalStatusUpdate {
        let mut combined = self.noop_update();
        for change in update.activity {
            let edges = self.tracker.handle_program_activity(change.activity);
            // A hook-owned row ignores activity that carries no report to weigh.
            if update.payloads.is_empty() && self.hook_at_ms.is_none() {
                self.fold_tracker_edges(&edges, now_ms, &mut combined);
            }
        }
        for item in update.payloads {
            if item.removes_row {
                if self.hook_at_ms.is_some() {
                    continue;
                }
                let cleared = self.clear();
                combined.display_changed |= cleared.display_changed;
                combined.cleared |= cleared.cleared;
                continue;
            }
            let next = self.apply_terminal_payload(item.payload, now_ms);
            combined.display_changed |= next.display_changed;
            combined.refreshed |= next.refreshed;
            combined.state = next.state;
            combined.outcome = next.outcome;
            combined.state_started_at_ms = next.state_started_at_ms;
            if next.transition.is_some() {
                combined.transition = next.transition;
            }
        }
        combined
    }

    /// A terminal report (OSC 9999/7501): yields to a hook-owned row as `hook-precedence.ts` does.
    fn apply_terminal_payload(
        &mut self,
        payload: ParsedAgentStatusPayload,
        now_ms: i64,
    ) -> TerminalStatusUpdate {
        if payload.state != AgentStatusState::Working {
            self.program_working_since_ms = None;
        } else if self.program_state != Some(AgentStatusState::Working) {
            self.program_working_since_ms = Some(now_ms);
        }
        self.program_state = Some(payload.state);
        if let (Some(hook_at), Some(hook_state)) = (self.hook_at_ms, self.explicit_state) {
            if !self.hook_yields(&payload, hook_state, hook_at, now_ms) {
                return self.noop_update();
            }
            self.hook_at_ms = None;
        }
        self.apply_explicit_payload(payload, now_ms)
    }

    fn hook_yields(
        &self,
        payload: &ParsedAgentStatusPayload,
        hook_state: AgentStatusState,
        hook_at: i64,
        now_ms: i64,
    ) -> bool {
        use AgentStatusState::{Blocked, Done, Waiting, Working};
        let same_agent = payload
            .agent_type
            .as_ref()
            .is_none_or(|a| self.agent_type.as_ref() == Some(a));
        if !same_agent && hook_state == Done {
            return true;
        }
        if payload.state == hook_state {
            return false;
        }
        let silent = now_ms.saturating_sub(hook_at) >= HOOK_SILENCE_BEFORE_PROGRAM_STATUS_MS;
        // A settled turn yields only to work begun after it.
        if hook_state == Done && matches!(payload.state, Waiting | Working) {
            return self
                .program_working_since_ms
                .is_some_and(|since| since > hook_at)
                && (payload.state == Waiting || silent);
        }
        // An open question sends no hooks, so `working` begun before it proves nothing.
        if matches!(hook_state, Waiting | Blocked)
            && payload.state == Working
            && self
                .program_working_since_ms
                .is_some_and(|since| since <= hook_at)
        {
            return false;
        }
        silent
    }

    fn apply_explicit_payload(
        &mut self,
        payload: ParsedAgentStatusPayload,
        now_ms: i64,
    ) -> TerminalStatusUpdate {
        let prev_display = self.display;
        let prev_phase = self.phase;

        let verdict = VerdictSource::from_parts(
            payload.state,
            payload.interrupted == Some(true),
            payload.main_agent.as_ref(),
        );
        let raw_phase = hook_row_agent_phase(verdict);
        let is_boundary = payload.session_boundary == Some(true);
        let next_phase = if is_boundary {
            AgentPhase::Rest
        } else {
            next_agent_phase(prev_phase, raw_phase)
        };
        let transition = hook_row_transition(prev_phase, raw_phase, verdict, is_boundary);

        self.phase = next_phase;
        let refreshed = payload.state != AgentStatusState::Done
            && (self.explicit_state != Some(payload.state)
                || now_ms.saturating_sub(self.refreshed_at_ms) >= FRESHNESS_REFRESH_MS);
        if refreshed {
            self.refreshed_at_ms = now_ms;
        }
        self.payload_owned = true;
        self.explicit_state = Some(payload.state);
        self.outcome = verdict.main_agent_outcome;
        self.updated_at_ms = now_ms;
        self.has_active_program = payload.state != AgentStatusState::Done;
        if let Some(t) = payload.agent_type {
            self.agent_type = Some(sanitize_single_line(&t, MAX_AGENT_LABEL_CHARS));
        }
        if let Some(tn) = payload.tool_name {
            self.tool_name = sanitize_single_line(&tn, 60);
        } else if payload.state == AgentStatusState::Done {
            self.tool_name.clear();
        }
        if let Some(ti) = payload.tool_input {
            self.tool_input = sanitize_single_line(&ti, 160);
        } else if payload.state == AgentStatusState::Done {
            self.tool_input.clear();
        }
        if let Some(msg) = payload.last_assistant_message {
            self.message = sanitize_single_line(&msg, MAX_MESSAGE_CHARS);
        } else if payload.state == AgentStatusState::Working {
            self.message.clear();
        }

        if prev_phase != next_phase || self.state_started_at_ms == 0 {
            // Local receive time: a payload stamp is untrusted output.
            self.state_started_at_ms = now_ms;
        }

        self.display = match payload.state {
            AgentStatusState::Working => TerminalDisplayStatus::Working,
            AgentStatusState::Waiting | AgentStatusState::Blocked => {
                TerminalDisplayStatus::NeedsAttention
            }
            AgentStatusState::Done => {
                if is_boundary {
                    TerminalDisplayStatus::Idle
                } else if matches!(
                    agent_verdict_display_mark(verdict),
                    Some(VerdictDisplayMark::Failed)
                ) {
                    TerminalDisplayStatus::Failed
                } else {
                    TerminalDisplayStatus::Idle
                }
            }
        };

        TerminalStatusUpdate {
            display_changed: prev_display != self.display,
            transition,
            state: Some(payload.state),
            outcome: self.outcome,
            state_started_at_ms: self.state_started_at_ms,
            refreshed,
            ..self.noop_update()
        }
    }

    fn handle_title(&mut self, title: &str, now_ms: i64) -> TerminalStatusUpdate {
        let mut out = self.noop_update();
        let edges = self.tracker.handle_title(title, false);
        // Explicit OSC 7501/9999 state outranks title heuristics while fresh; only exit passes.
        let owned = self.payload_owned
            && now_ms.saturating_sub(self.updated_at_ms) <= AGENT_STATUS_STALE_AFTER_MS;
        if owned {
            if edges.contains(&TrackerEdge::AgentExited) {
                self.fold_tracker_edges(&[TrackerEdge::AgentExited], now_ms, &mut out);
            }
            return out;
        }
        self.payload_owned = false;
        self.fold_tracker_edges(&edges, now_ms, &mut out);
        // A rest-to-permission title has no tracker edge but still needs its dot.
        let prev = self.display;
        match detect_agent_status_from_title(title) {
            Some(TitleAgentStatus::Permission) => {
                self.phase = AgentPhase::NeedsYou;
                self.explicit_state = Some(AgentStatusState::Waiting);
                self.display = TerminalDisplayStatus::NeedsAttention;
            }
            Some(TitleAgentStatus::Idle) if prev == TerminalDisplayStatus::NeedsAttention => {
                self.phase = AgentPhase::Rest;
                self.explicit_state = None;
                self.display = TerminalDisplayStatus::Idle;
            }
            _ => {}
        }
        out.display_changed |= prev != self.display;
        out
    }

    fn fold_tracker_edges(
        &mut self,
        edges: &[TrackerEdge],
        now_ms: i64,
        out: &mut TerminalStatusUpdate,
    ) {
        for edge in edges {
            let prev_display = self.display;
            let prev_phase = self.phase;
            match edge {
                TrackerEdge::BecameWorking => {
                    self.phase = AgentPhase::Working;
                    self.explicit_state = Some(AgentStatusState::Working);
                    self.outcome = None;
                    self.display = TerminalDisplayStatus::Working;
                    self.state_started_at_ms = now_ms;
                    self.updated_at_ms = now_ms;
                    self.has_active_program = true;
                    if prev_phase != AgentPhase::NeedsYou {
                        out.transition = Some(AgentTransition::PromptSubmitted);
                    }
                    out.state = Some(AgentStatusState::Working);
                    out.state_started_at_ms = now_ms;
                }
                TrackerEdge::BecameIdle { meta, .. } => {
                    self.updated_at_ms = now_ms;
                    self.state_started_at_ms = now_ms;
                    if meta.status == TitleAgentStatus::Permission {
                        self.phase = AgentPhase::NeedsYou;
                        self.explicit_state = Some(AgentStatusState::Waiting);
                        self.display = TerminalDisplayStatus::NeedsAttention;
                        out.transition = Some(AgentTransition::NeedsInput);
                        out.state = Some(AgentStatusState::Waiting);
                    } else {
                        self.phase = AgentPhase::Done;
                        self.explicit_state = Some(AgentStatusState::Done);
                        self.outcome = None;
                        self.display = TerminalDisplayStatus::Idle;
                        self.has_active_program = false;
                        if !meta.stale_working_title_clear && prev_phase == AgentPhase::Working {
                            out.transition = Some(AgentTransition::TurnFinished);
                            out.state = Some(AgentStatusState::Done);
                        }
                    }
                    out.state_started_at_ms = now_ms;
                }
                TrackerEdge::AgentExited => {
                    let cleared = self.clear();
                    out.display_changed |= cleared.display_changed;
                    out.cleared |= cleared.cleared;
                }
            }
            out.display_changed |= prev_display != self.display;
        }
    }

    fn agent_label(&self) -> String {
        match self.agent_type.as_deref() {
            Some("claude") => "Claude".to_owned(),
            Some("codex") => "Codex".to_owned(),
            Some("gemini") => "Gemini".to_owned(),
            Some("opencode") => "OpenCode".to_owned(),
            Some("opencode2") => "OpenCode 2".to_owned(),
            Some("pi") => "Pi".to_owned(),
            Some("omp") => "OMP".to_owned(),
            Some("aider") => "Aider".to_owned(),
            Some("cursor") => "Cursor".to_owned(),
            Some("goose") => "Goose".to_owned(),
            Some("amp") => "Amp".to_owned(),
            Some("droid") => "Droid".to_owned(),
            Some("grok") => "Grok".to_owned(),
            Some("copilot") => "GitHub Copilot".to_owned(),
            Some("kimi") => "Kimi".to_owned(),
            Some("kiro") => "Kiro".to_owned(),
            Some("qwen-code") => "Qwen Code".to_owned(),
            Some("qoder") => "Qoder CLI".to_owned(),
            Some("qoder-cn") => "Qoder CLI CN".to_owned(),
            Some(other) => other.to_owned(),
            None => "Agent".to_owned(),
        }
    }

    /// Text fields stay empty here; `handle_osc_event` fills them for transitions.
    fn noop_update(&self) -> TerminalStatusUpdate {
        TerminalStatusUpdate {
            display_changed: false,
            transition: None,
            state: None,
            outcome: None,
            agent_label: String::new(),
            title: String::new(),
            message: String::new(),
            tool_name: String::new(),
            tool_input: String::new(),
            state_started_at_ms: self.state_started_at_ms,
            cleared: false,
            display: self.display,
            fresh_deadline_ms: None,
            pane_closed: false,
            transient_auth_block: false,
            refreshed: false,
        }
    }
}
