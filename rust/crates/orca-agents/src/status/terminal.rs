//! Unified per-terminal status state machine consuming `orca_terminal::OscEvent` directly.
//!
//! No double scanning of the PTY byte stream: callers feed events already produced by
//! `orca_terminal::OscScanner`.

use orca_terminal::OscEvent;

use super::contracts::{
    AGENT_STATUS_STALE_AFTER_MS, AgentStatusState, AgentTurnOutcome, FreshnessInput,
    ParsedAgentStatusPayload, is_agent_status_fresh, parse_agent_status_payload,
};
use super::facet::ProgramStatusFacet;
use super::lifecycle::{
    AgentPhase, AgentTransition, VerdictDisplayMark, VerdictSource, agent_verdict_display_mark,
    hook_row_agent_phase, hook_row_transition, next_agent_phase,
};
use super::projector::ProgramStatusProjector;
use super::text::sanitize_single_line;
use super::title::{AgentStatusTracker, TitleAgentStatus, TrackerEdge};

const MAX_DISPLAY_TITLE_CHARS: usize = 120;
const MAX_AGENT_LABEL_CHARS: usize = 40;
const MAX_MESSAGE_CHARS: usize = 200;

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
}

impl TerminalStatusUpdate {
    #[must_use]
    pub fn is_noop(&self) -> bool {
        !self.display_changed && self.transition.is_none() && !self.cleared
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
        }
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

    /// Returns the millisecond timestamp at which a non-done state decays as stale,
    /// or `None` when idle/done (so zero timers are armed while idle).
    #[must_use]
    pub fn next_freshness_deadline_ms(&self) -> Option<i64> {
        let state = self.explicit_state?;
        if state == AgentStatusState::Done {
            return None;
        }
        Some(
            self.updated_at_ms
                .saturating_add(AGENT_STATUS_STALE_AFTER_MS),
        )
    }

    /// Decays a stale non-done state back to idle if `now_ms` passed the threshold.
    pub fn expire_stale(&mut self, now_ms: i64) -> Option<TerminalStatusUpdate> {
        let state = self.explicit_state?;
        if state == AgentStatusState::Done {
            return None;
        }
        let fresh = is_agent_status_fresh(
            FreshnessInput {
                state,
                updated_at_ms: self.updated_at_ms,
                evidence_observed_at_ms: None,
                mirrored_evidence_received_at_ms: None,
                restored_unconfirmed: false,
                structured_host_owned: false,
            },
            now_ms,
            AGENT_STATUS_STALE_AFTER_MS,
        );
        if fresh {
            return None;
        }
        Some(self.clear())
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
        TerminalStatusUpdate {
            display_changed: had_state,
            transition: None,
            state: None,
            outcome: None,
            agent_label: String::new(),
            title: self.title.clone(),
            message: String::new(),
            tool_name: String::new(),
            tool_input: String::new(),
            state_started_at_ms: 0,
            cleared: had_state,
        }
    }

    /// Processes a single event already extracted by `orca_terminal::OscScanner`.
    pub fn handle_osc_event(&mut self, event: &OscEvent, now_ms: i64) -> TerminalStatusUpdate {
        match event {
            OscEvent::Title(raw) => {
                let clean = sanitize_single_line(raw, MAX_DISPLAY_TITLE_CHARS);
                self.title = clean.clone();
                self.handle_title(&clean, now_ms)
            }
            OscEvent::AgentStatus(raw) => {
                let Ok(text) = std::str::from_utf8(raw) else {
                    return self.noop_update();
                };
                let Some(payload) = parse_agent_status_payload(text) else {
                    return self.noop_update();
                };
                self.apply_explicit_payload(payload, now_ms)
            }
            OscEvent::ProgramStatus(raw) => {
                let Ok(text) = std::str::from_utf8(raw) else {
                    return self.noop_update();
                };
                let update = self.projector.on_program_status_body(text, 0, now_ms);
                self.apply_program_update(update, now_ms)
            }
            OscEvent::PromptStart => {
                let update = self.projector.on_prompt_start(0, now_ms);
                self.apply_program_update(update, now_ms)
            }
            OscEvent::FullReset => {
                let update = self.projector.on_full_reset(0, now_ms);
                self.tracker.reset();
                let mut res = self.apply_program_update(update, now_ms);
                if self.display != TerminalDisplayStatus::Idle {
                    let cleared = self.clear();
                    res.display_changed |= cleared.display_changed;
                    res.cleared |= cleared.cleared;
                }
                res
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
            if update.payloads.is_empty() {
                self.fold_tracker_edges(&edges, now_ms, &mut combined);
            }
        }
        for item in update.payloads {
            if item.removes_row && item.at_program_end {
                let cleared = self.clear();
                combined.display_changed |= cleared.display_changed;
                combined.cleared |= cleared.cleared;
                continue;
            }
            let next = self.apply_explicit_payload(item.payload, now_ms);
            combined.display_changed |= next.display_changed;
            if next.transition.is_some() {
                combined.transition = next.transition;
                combined.state = next.state;
                combined.outcome = next.outcome;
                combined.agent_label = next.agent_label;
                combined.message = next.message;
                combined.tool_name = next.tool_name;
                combined.tool_input = next.tool_input;
                combined.state_started_at_ms = next.state_started_at_ms;
            }
            if item.removes_row {
                self.has_active_program = false;
                if self.explicit_state == Some(AgentStatusState::Done)
                    && self.outcome != Some(AgentTurnOutcome::Failure)
                {
                    let prev = self.display;
                    self.display = TerminalDisplayStatus::Idle;
                    combined.display_changed |= prev != self.display;
                    combined.cleared = true;
                }
            }
        }
        combined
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
            self.state_started_at_ms = payload
                .main_agent
                .as_ref()
                .map_or(now_ms, |m| m.state_started_at_ms);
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
            agent_label: self.agent_label(),
            title: self.title.clone(),
            message: self.message.clone(),
            tool_name: self.tool_name.clone(),
            tool_input: self.tool_input.clone(),
            state_started_at_ms: self.state_started_at_ms,
            cleared: false,
        }
    }

    fn handle_title(&mut self, title: &str, now_ms: i64) -> TerminalStatusUpdate {
        let mut out = self.noop_update();
        let edges = self.tracker.handle_title(title, false);
        // Explicit OSC 7501/9999 state outranks title heuristics while active.
        if self.projector.last_activity().is_some() {
            return out;
        }
        self.fold_tracker_edges(&edges, now_ms, &mut out);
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
        out.agent_label = self.agent_label();
        out.title = self.title.clone();
        out.message = self.message.clone();
        out.tool_name = self.tool_name.clone();
        out.tool_input = self.tool_input.clone();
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

    fn noop_update(&self) -> TerminalStatusUpdate {
        TerminalStatusUpdate {
            display_changed: false,
            transition: None,
            state: None,
            outcome: None,
            agent_label: self.agent_label(),
            title: self.title.clone(),
            message: self.message.clone(),
            tool_name: self.tool_name.clone(),
            tool_input: self.tool_input.clone(),
            state_started_at_ms: self.state_started_at_ms,
            cleared: false,
        }
    }
}
