//! Display-safe OSC 7501 facet carried beside a status row.
//!
//! Mirrors `src/shared/program-status/facet.ts`.

use serde::{Deserialize, Serialize};

use super::protocol::{ProgramStatusKind, ProgramStatusState};
use super::records::ProgramStatusRecord;
use super::text::{is_invisible_formatting, truncate_with_ellipsis};

pub const PROGRAM_STATUS_MESSAGE_MAX_LENGTH: usize = 400;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProgramStatusFacet {
    pub state: ProgramStatusState,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub kind: Option<ProgramStatusKind>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub progress: Option<u8>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub message: Option<String>,
    /// When the report that produced this facet was read (ms).
    pub observed_at_ms: i64,
}

/// Strip bidi/invisible formatting and bound to 400 chars (UTF-16-safe char count).
#[must_use]
pub fn program_status_display_text(text: Option<&str>) -> Option<String> {
    let raw = text?;
    let cleaned: String = raw
        .chars()
        .filter(|&c| !is_invisible_formatting(c))
        .collect();
    let trimmed = cleaned.trim();
    if trimmed.is_empty() {
        return None;
    }
    Some(truncate_with_ellipsis(
        trimmed,
        PROGRAM_STATUS_MESSAGE_MAX_LENGTH,
    ))
}

#[must_use]
pub fn program_status_facet_from_record(
    record: &ProgramStatusRecord,
    observed_at_ms: i64,
) -> ProgramStatusFacet {
    ProgramStatusFacet {
        state: record.state,
        kind: record.kind,
        progress: record.progress,
        message: program_status_display_text(record.msg.as_deref()),
        observed_at_ms,
    }
}

#[must_use]
pub fn program_status_facets_equal(
    a: Option<&ProgramStatusFacet>,
    b: Option<&ProgramStatusFacet>,
) -> bool {
    match (a, b) {
        (None, None) => true,
        (Some(l), Some(r)) => {
            l.state == r.state
                && l.kind == r.kind
                && l.progress == r.progress
                && l.message == r.message
        }
        _ => false,
    }
}

#[must_use]
pub fn program_status_activity(
    root: Option<&ProgramStatusRecord>,
) -> Option<super::title::TitleAgentStatus> {
    use super::title::TitleAgentStatus;
    match root?.state {
        ProgramStatusState::Working => Some(TitleAgentStatus::Working),
        ProgramStatusState::Blocked => Some(TitleAgentStatus::Permission),
        ProgramStatusState::Idle | ProgramStatusState::Done | ProgramStatusState::Error => {
            Some(TitleAgentStatus::Idle)
        }
    }
}
