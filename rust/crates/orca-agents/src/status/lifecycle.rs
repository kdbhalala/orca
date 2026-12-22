//! Agent lifecycle phases, turn outcomes, verdicts, and transition rules.
//!
//! Mirrors `src/shared/agent-status/lifecycle/{agent-transitions,agent-turn-outcome,agent-completion-time,main-agent-status,agent-main-agent-verdict}.ts`.

use super::contracts::{AgentMainAgentStatus, AgentStatusState, AgentTurnOutcome};
use super::facet::ProgramStatusFacet;
use super::protocol::{ProgramStatusKind, ProgramStatusState};
use super::title::{TitleAgentStatus, detect_agent_status_from_title};

/// Wait out brief done->working milestones before announcing finishes.
pub const AGENT_DONE_QUIET_MS: i64 = 1_500;
/// Wait out brief OSC 7501 blocked:auth spikes while agents refresh an expired token.
pub const AGENT_AUTH_BLOCK_QUIET_MS: i64 = 3_000;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum AgentPhase {
    NeedsYou,
    Done,
    Working,
    Rest,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum AgentTransition {
    PromptSubmitted,
    TurnFinished,
    Errored,
    NeedsInput,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum VerdictDisplayMark {
    Failed,
    Interrupted,
    Unconfirmed,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct VerdictSource {
    pub state: AgentStatusState,
    pub interrupted: bool,
    pub main_agent_state: Option<AgentStatusState>,
    pub main_agent_outcome: Option<AgentTurnOutcome>,
}

impl VerdictSource {
    #[must_use]
    pub fn from_parts(
        state: AgentStatusState,
        interrupted: bool,
        main_agent: Option<&AgentMainAgentStatus>,
    ) -> Self {
        Self {
            state,
            interrupted,
            main_agent_state: main_agent.map(|m| m.state),
            main_agent_outcome: main_agent.and_then(|m| m.outcome),
        }
    }
}

#[must_use]
pub const fn main_agent_state(
    state: AgentStatusState,
    main_agent: Option<&AgentMainAgentStatus>,
) -> AgentStatusState {
    match main_agent {
        Some(m) => m.state,
        None => state,
    }
}

#[must_use]
pub const fn main_agent_done_at(
    state: AgentStatusState,
    state_started_at_ms: i64,
    main_agent: Option<&AgentMainAgentStatus>,
) -> Option<i64> {
    match main_agent {
        Some(m) if matches!(m.state, AgentStatusState::Done) => Some(m.state_started_at_ms),
        Some(_) => None,
        None if matches!(state, AgentStatusState::Done) => Some(state_started_at_ms),
        None => None,
    }
}

/// Read finished lead outcome even while children run; legacy `interrupted` means cancellation.
#[must_use]
pub const fn agent_main_agent_verdict(row: VerdictSource) -> Option<AgentTurnOutcome> {
    if let Some(lead_state) = row.main_agent_state
        && !matches!(lead_state, AgentStatusState::Done)
    {
        return None;
    }
    if let Some(outcome) = row.main_agent_outcome {
        return Some(outcome);
    }
    if matches!(row.state, AgentStatusState::Done) && row.interrupted {
        Some(AgentTurnOutcome::Cancellation)
    } else {
        None
    }
}

#[must_use]
pub const fn agent_verdict_display_mark(row: VerdictSource) -> Option<VerdictDisplayMark> {
    match agent_main_agent_verdict(row) {
        Some(AgentTurnOutcome::Failure | AgentTurnOutcome::Interruption) => {
            Some(VerdictDisplayMark::Failed)
        }
        Some(AgentTurnOutcome::Cancellation | AgentTurnOutcome::Superseded) => {
            if matches!(row.state, AgentStatusState::Done) {
                Some(VerdictDisplayMark::Interrupted)
            } else {
                None
            }
        }
        Some(AgentTurnOutcome::Unconfirmed) => {
            if matches!(row.state, AgentStatusState::Done) {
                Some(VerdictDisplayMark::Unconfirmed)
            } else {
                None
            }
        }
        Some(AgentTurnOutcome::Success) | None => None,
    }
}

#[must_use]
pub const fn agent_turn_ended_on_purpose(row: VerdictSource) -> bool {
    matches!(
        agent_main_agent_verdict(row),
        Some(AgentTurnOutcome::Cancellation | AgentTurnOutcome::Superseded)
    )
}

#[must_use]
pub const fn agent_turn_ended_uncleanly(row: VerdictSource) -> bool {
    matches!(
        agent_main_agent_verdict(row),
        Some(
            AgentTurnOutcome::Cancellation
                | AgentTurnOutcome::Superseded
                | AgentTurnOutcome::Failure
                | AgentTurnOutcome::Interruption
                | AgentTurnOutcome::Unconfirmed
        )
    )
}

#[must_use]
pub fn is_transient_auth_block_status(
    state: AgentStatusState,
    facet: Option<&ProgramStatusFacet>,
) -> bool {
    state == AgentStatusState::Blocked
        && facet.is_some_and(|f| {
            f.state == ProgramStatusState::Blocked && f.kind == Some(ProgramStatusKind::Auth)
        })
}

/// A hook/OSC row's phase. A turn the user stopped is not news, so it rests.
#[must_use]
pub const fn hook_row_agent_phase(row: VerdictSource) -> AgentPhase {
    match row.state {
        AgentStatusState::Blocked | AgentStatusState::Waiting => AgentPhase::NeedsYou,
        AgentStatusState::Working => AgentPhase::Working,
        AgentStatusState::Done => {
            if agent_turn_ended_on_purpose(row) {
                AgentPhase::Rest
            } else {
                AgentPhase::Done
            }
        }
    }
}

/// A hookless agent's phase from its terminal title.
#[must_use]
pub fn title_agent_phase(title: &str) -> AgentPhase {
    match detect_agent_status_from_title(title) {
        Some(TitleAgentStatus::Permission) => AgentPhase::NeedsYou,
        Some(TitleAgentStatus::Working) => AgentPhase::Working,
        Some(TitleAgentStatus::Idle) => AgentPhase::Done,
        None => AgentPhase::Rest,
    }
}

/// A pane's phase after observing `observed`. Done only follows a turn.
#[must_use]
pub const fn next_agent_phase(previous: AgentPhase, observed: AgentPhase) -> AgentPhase {
    if matches!((previous, observed), (AgentPhase::Rest, AgentPhase::Done)) {
        AgentPhase::Rest
    } else {
        observed
    }
}

#[must_use]
pub const fn agent_phase_transition(from: AgentPhase, to: AgentPhase) -> Option<AgentTransition> {
    if matches!(
        (from, to),
        (AgentPhase::NeedsYou, AgentPhase::NeedsYou)
            | (AgentPhase::Done, AgentPhase::Done)
            | (AgentPhase::Working, AgentPhase::Working)
            | (AgentPhase::Rest, AgentPhase::Rest)
    ) {
        return None;
    }
    match to {
        AgentPhase::NeedsYou => Some(AgentTransition::NeedsInput),
        AgentPhase::Done => Some(AgentTransition::TurnFinished),
        AgentPhase::Working => {
            if matches!(from, AgentPhase::NeedsYou) {
                None
            } else {
                Some(AgentTransition::PromptSubmitted)
            }
        }
        AgentPhase::Rest => None,
    }
}

/// Session boundaries settle a pane without completing a turn: phase becomes done with no news.
#[must_use]
pub const fn hook_row_transition(
    from: AgentPhase,
    to: AgentPhase,
    row: VerdictSource,
    session_boundary: bool,
) -> Option<AgentTransition> {
    if matches!(to, AgentPhase::Done) && session_boundary {
        return None;
    }
    match agent_phase_transition(from, to) {
        Some(AgentTransition::TurnFinished)
            if matches!(
                agent_verdict_display_mark(row),
                Some(VerdictDisplayMark::Failed)
            ) =>
        {
            Some(AgentTransition::Errored)
        }
        other => other,
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct StateHistoryEntry {
    pub state: AgentStatusState,
    pub started_at_ms: i64,
    pub interrupted: bool,
    pub outcome: Option<AgentTurnOutcome>,
}

/// Derive completion timestamp mirroring `agent-completion-time.ts`.
#[must_use]
pub fn agent_entry_completion_at(
    row: VerdictSource,
    state_started_at_ms: i64,
    session_boundary: bool,
    state_history: &[StateHistoryEntry],
) -> Option<i64> {
    if row.state != AgentStatusState::Done || agent_turn_ended_on_purpose(row) {
        return None;
    }
    if session_boundary {
        let max = state_history
            .iter()
            .filter(|h| {
                h.state == AgentStatusState::Done
                    && !agent_turn_ended_on_purpose(VerdictSource {
                        state: h.state,
                        interrupted: h.interrupted,
                        main_agent_state: Some(h.state),
                        main_agent_outcome: h.outcome,
                    })
            })
            .map(|h| h.started_at_ms)
            .max();
        return max.filter(|&m| m > 0);
    }
    Some(state_started_at_ms)
}
