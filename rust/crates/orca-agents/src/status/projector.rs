//! OSC 7501 -> agent-status projector and title/activity ordering.
//!
//! Mirrors `src/shared/program-status/{agent-status-projector,terminal-agent-status-processor,title-activity-order}.ts`.
//! Note: child-work folding (`subagents`) is out of scope for T84 slice 1 and reported as open.

use super::contracts::{
    AgentMainAgentStatus, AgentStatusState, AgentTurnOutcome, ParsedAgentStatusPayload,
};
use super::facet::{
    ProgramStatusFacet, program_status_activity, program_status_display_text,
    program_status_facet_from_record, program_status_facets_equal,
};
use super::protocol::{ProgramStatusMessage, ProgramStatusState, parse_program_status_body};
use super::records::{ProgramStatusRecord, ProgramStatusRecordSet};
use super::title::TitleAgentStatus;

/// OSC 7501 `app` ids whose Orca agent id differs. Other apps pass through verbatim.
#[must_use]
pub fn agent_type_for_program_status_app(app: Option<&str>) -> Option<String> {
    let app = app?;
    let mapped = match app {
        "claude-code" => "claude",
        "dsh-tui" => "dsh",
        "grok-build" => "grok",
        "kimi-code" => "kimi",
        "kiro-cli" => "kiro",
        "mcode" => "minimax-code",
        "qodercli" => "qoder",
        "qoderclicn" => "qoder-cn",
        other => other,
    };
    Some(mapped.to_owned())
}

fn blocked_state(record: &ProgramStatusRecord) -> AgentStatusState {
    if record.kind.is_some_and(|k| k.is_turn_scoped()) {
        AgentStatusState::Waiting
    } else {
        AgentStatusState::Blocked
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct RootProjection {
    state: AgentStatusState,
    outcome: Option<AgentTurnOutcome>,
    session_boundary: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProgramStatusPayload {
    pub payload: ParsedAgentStatusPayload,
    pub offset: usize,
    pub removes_row: bool,
    pub at_program_end: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProgramActivityChange {
    pub offset: usize,
    pub activity: Option<TitleAgentStatus>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PlacedProgramActivity {
    pub before_title: usize,
    pub activity: Option<TitleAgentStatus>,
}

/// Interleave explicit activity with titles in chunk order.
#[must_use]
pub fn place_program_activity_among_titles(
    title_ends: &[usize],
    activity: &[ProgramActivityChange],
) -> Vec<PlacedProgramActivity> {
    let mut title_index = 0usize;
    activity
        .iter()
        .map(|change| {
            while title_index < title_ends.len() && title_ends[title_index] <= change.offset {
                title_index += 1;
            }
            PlacedProgramActivity {
                before_title: title_index,
                activity: change.activity,
            }
        })
        .collect()
}

#[derive(Debug, Default)]
pub struct ProgramStatusUpdate {
    pub payloads: Vec<ProgramStatusPayload>,
    pub activity: Vec<ProgramActivityChange>,
    /// `Some(Some(facet))` when set/changed, `Some(None)` when removed, `None` when unchanged.
    pub facet: Option<Option<ProgramStatusFacet>>,
}

/// Pure, stateful OSC 7501 projector. Callers pass timestamps in milliseconds.
#[derive(Debug, Default)]
pub struct ProgramStatusProjector {
    records: ProgramStatusRecordSet,
    last_root: Option<RootProjection>,
    last_payload: Option<ParsedAgentStatusPayload>,
    root_state_started_at_ms: i64,
    last_facet: Option<ProgramStatusFacet>,
    last_activity: Option<TitleAgentStatus>,
    invocation_ended: bool,
    reported_since_end: bool,
}

impl ProgramStatusProjector {
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    #[must_use]
    pub fn last_facet(&self) -> Option<&ProgramStatusFacet> {
        self.last_facet.as_ref()
    }

    #[must_use]
    pub fn last_activity(&self) -> Option<TitleAgentStatus> {
        self.last_activity
    }

    /// Processes a raw OSC 7501 body (bytes after `7501;` up to BEL/ST).
    pub fn on_program_status_body(
        &mut self,
        body: &str,
        offset: usize,
        now_ms: i64,
    ) -> ProgramStatusUpdate {
        let Some(msg) = parse_program_status_body(body) else {
            return ProgramStatusUpdate::default();
        };
        match msg {
            ProgramStatusMessage::Query => ProgramStatusUpdate::default(),
            ProgramStatusMessage::Report(report) => {
                let changed = self.records.apply(report);
                self.reported_since_end = true;
                self.finish_event(changed, false, offset, now_ms)
            }
        }
    }

    /// OSC 133;A — the shell returned to a prompt; non-outliving records end.
    pub fn on_prompt_start(&mut self, offset: usize, now_ms: i64) -> ProgramStatusUpdate {
        let changed = self.records.end_program();
        self.finish_event(changed, true, offset, now_ms)
    }

    /// RIS (`ESC c`) — full reset clears all records.
    pub fn on_full_reset(&mut self, offset: usize, now_ms: i64) -> ProgramStatusUpdate {
        let changed = self.records.reset();
        self.finish_event(changed, true, offset, now_ms)
    }

    pub fn reset(&mut self) {
        self.records.reset();
        self.last_root = None;
        self.last_payload = None;
        self.root_state_started_at_ms = 0;
        self.last_facet = None;
        self.last_activity = None;
        self.invocation_ended = false;
        self.reported_since_end = false;
    }

    fn finish_event(
        &mut self,
        changed: bool,
        ended: bool,
        offset: usize,
        now_ms: i64,
    ) -> ProgramStatusUpdate {
        let mut out = ProgramStatusUpdate::default();
        let facet_before = self.last_facet.clone();
        let ends_invocation = ended && self.reported_since_end;
        if ends_invocation {
            self.reported_since_end = false;
            if self.last_activity.is_some() {
                self.last_activity = None;
                out.activity.push(ProgramActivityChange {
                    offset,
                    activity: None,
                });
            }
        }
        if changed {
            let root = self.records.root();
            if !ended {
                let next_activity = program_status_activity(root.as_ref());
                if next_activity != self.last_activity {
                    self.last_activity = next_activity;
                    out.activity.push(ProgramActivityChange {
                        offset,
                        activity: next_activity,
                    });
                }
            }
            let next_facet = root
                .as_ref()
                .map(|r| program_status_facet_from_record(r, now_ms));
            if !program_status_facets_equal(self.last_facet.as_ref(), next_facet.as_ref()) {
                self.last_facet = next_facet;
            }
            let payload = self.project(root.as_ref(), now_ms);
            if root.is_none() && !self.records.has_descendants() {
                let fallback = payload.unwrap_or_else(|| {
                    let mut p = ParsedAgentStatusPayload::with_state(AgentStatusState::Done);
                    p.session_boundary = Some(true);
                    p
                });
                out.payloads.push(ProgramStatusPayload {
                    payload: fallback,
                    offset,
                    removes_row: true,
                    at_program_end: ended,
                });
            } else if let Some(p) = payload {
                out.payloads.push(ProgramStatusPayload {
                    payload: p,
                    offset,
                    removes_row: false,
                    at_program_end: ended,
                });
            }
        }
        if ends_invocation {
            self.invocation_ended = true;
        }
        if self.last_facet != facet_before
            && !program_status_facets_equal(self.last_facet.as_ref(), facet_before.as_ref())
        {
            out.facet = Some(self.last_facet.clone());
        }
        out
    }

    fn project_root(
        &self,
        root: Option<&ProgramStatusRecord>,
        new_invocation: bool,
    ) -> Option<RootProjection> {
        let Some(root) = root else {
            return match self.last_root {
                Some(prev) if !prev.session_boundary => Some(RootProjection {
                    state: AgentStatusState::Done,
                    outcome: None,
                    session_boundary: true,
                }),
                _ => None,
            };
        };
        match root.state {
            ProgramStatusState::Working => Some(RootProjection {
                state: AgentStatusState::Working,
                outcome: None,
                session_boundary: false,
            }),
            ProgramStatusState::Blocked => Some(RootProjection {
                state: blocked_state(root),
                outcome: None,
                session_boundary: false,
            }),
            ProgramStatusState::Done => Some(RootProjection {
                state: AgentStatusState::Done,
                outcome: Some(AgentTurnOutcome::Success),
                session_boundary: false,
            }),
            ProgramStatusState::Error => Some(RootProjection {
                state: AgentStatusState::Done,
                outcome: Some(AgentTurnOutcome::Failure),
                session_boundary: false,
            }),
            ProgramStatusState::Idle => {
                if new_invocation
                    || self.last_root.is_none()
                    || self.last_root.is_some_and(|r| r.session_boundary)
                {
                    return Some(RootProjection {
                        state: AgentStatusState::Done,
                        outcome: None,
                        session_boundary: true,
                    });
                }
                if let Some(prev) = self.last_root
                    && prev.state == AgentStatusState::Done
                {
                    return Some(prev);
                }
                // OpenCode ends every turn with idle, never done.
                if root.app.as_deref() == Some("opencode") {
                    Some(RootProjection {
                        state: AgentStatusState::Done,
                        outcome: None,
                        session_boundary: false,
                    })
                } else {
                    Some(RootProjection {
                        state: AgentStatusState::Done,
                        outcome: None,
                        session_boundary: true,
                    })
                }
            }
        }
    }

    fn project(
        &mut self,
        root: Option<&ProgramStatusRecord>,
        now_ms: i64,
    ) -> Option<ParsedAgentStatusPayload> {
        let new_invocation = self.invocation_ended;
        self.invocation_ended = false;
        let projection = self.project_root(root, new_invocation);
        let Some(projection) = projection else {
            self.last_root = None;
            self.last_payload = None;
            return None;
        };
        if new_invocation
            || self.last_root.is_none_or(|prev| {
                prev.state != projection.state || prev.outcome != projection.outcome
            })
        {
            self.root_state_started_at_ms = now_ms;
            self.last_payload = None;
        }
        self.last_root = Some(projection);
        let agent_type = agent_type_for_program_status_app(root.and_then(|r| r.app.as_deref()));
        let msg = program_status_display_text(root.and_then(|r| r.msg.as_deref()));
        let mut payload = ParsedAgentStatusPayload::with_state(projection.state);
        payload.agent_type = agent_type;
        if let Some(m) = msg {
            if projection.state != AgentStatusState::Done {
                payload.tool_input = Some(m);
            } else if !projection.session_boundary {
                payload.last_assistant_message = Some(m);
            }
        }
        if projection.session_boundary {
            payload.session_boundary = Some(true);
        }
        payload.main_agent = Some(AgentMainAgentStatus {
            state: projection.state,
            outcome: projection.outcome,
            stopping: None,
            state_started_at_ms: self.root_state_started_at_ms,
        });
        if self.last_payload.as_ref() == Some(&payload) {
            return None;
        }
        self.last_payload = Some(payload.clone());
        Some(payload)
    }
}
