//! Pure agent status state machine (T84 slice 1).
//!
//! No IO, no GPUI, explicit timestamps.

pub mod attention;
pub mod contracts;
pub mod facet;
pub mod lifecycle;
pub mod projector;
pub mod protocol;
pub mod records;
pub mod terminal;
pub mod text;
pub mod title;
mod title_providers;
mod title_tokens;

pub use attention::{
    AgentAttentionDecision, AgentAttentionDeliveryRequest, AgentAttentionRequest,
    AgentAttentionSuppressionCause, AgentAttentionUnreadReason, AgentAttentionUnreadWrite,
    LocalAttentionLedger, TerminalAttentionSubject, is_agent_turn_unacknowledged,
    resolve_agent_attention,
};
pub use contracts::{
    AGENT_STATUS_HYDRATE_MAX_AGE_MS, AGENT_STATUS_STALE_AFTER_MS, AgentMainAgentStatus,
    AgentStatusState, AgentTurnOutcome, AgentWorkingMode, FreshnessInput, ParsedAgentStatusPayload,
    is_agent_status_fresh, is_fresh_non_done_agent_status, parse_agent_status_payload,
};
pub use facet::{ProgramStatusFacet, program_status_activity, program_status_display_text};
pub use lifecycle::{
    AGENT_AUTH_BLOCK_QUIET_MS, AGENT_DONE_QUIET_MS, AgentPhase, AgentTransition, StateHistoryEntry,
    VerdictDisplayMark, VerdictSource, agent_entry_completion_at, agent_main_agent_verdict,
    agent_phase_transition, agent_turn_ended_on_purpose, agent_turn_ended_uncleanly,
    agent_verdict_display_mark, hook_row_agent_phase, hook_row_transition,
    is_transient_auth_block_status, main_agent_done_at, main_agent_state, next_agent_phase,
    title_agent_phase,
};
pub use projector::{
    PlacedProgramActivity, ProgramActivityChange, ProgramStatusPayload, ProgramStatusProjector,
    ProgramStatusUpdate, agent_type_for_program_status_app, place_program_activity_among_titles,
};
pub use protocol::{
    PROGRAM_STATUS_MAX_BODY_BYTES, PROGRAM_STATUS_OSC_PREFIX, PROGRAM_STATUS_QUERY_REPLY,
    ProgramStatusKind, ProgramStatusMessage, ProgramStatusReport, ProgramStatusReportState,
    ProgramStatusState, parse_program_status_body,
};
pub use records::{PROGRAM_STATUS_MAX_RECORDS, ProgramStatusRecord, ProgramStatusRecordSet};
pub use terminal::{
    TerminalDisplayStatus, TerminalStatusMachine, TerminalStatusSnapshot, TerminalStatusUpdate,
};
pub use title::{
    AgentStatusTracker, IdleEdge, TitleAgentStatus, TrackerEdge, detect_agent_status_from_title,
};
