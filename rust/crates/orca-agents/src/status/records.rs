//! One terminal's OSC 7501 record set (LRU-bounded at 256 records).
//!
//! Mirrors `src/shared/program-status/records.ts`.

use std::collections::VecDeque;

use super::protocol::{
    ProgramStatusKind, ProgramStatusReport, ProgramStatusReportState, ProgramStatusState,
};

/// Spec ceiling; LRU-evicted past it so a runaway program cannot grow memory.
pub const PROGRAM_STATUS_MAX_RECORDS: usize = 256;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProgramStatusRecord {
    /// `None` is the root record.
    pub id: Option<String>,
    pub state: ProgramStatusState,
    pub kind: Option<ProgramStatusKind>,
    pub progress: Option<u8>,
    /// Own `app`, or the nearest ancestor's when the report omitted it.
    pub app: Option<String>,
    pub title: Option<String>,
    pub msg: Option<String>,
}

#[derive(Debug, Clone)]
struct StoredRecord {
    key: String,
    id: Option<String>,
    state: ProgramStatusState,
    kind: Option<ProgramStatusKind>,
    progress: Option<u8>,
    own_app: Option<String>,
    title: Option<String>,
    msg: Option<String>,
}

fn is_at_or_beneath(id: &str, ancestor: &str) -> bool {
    id == ancestor
        || (id.len() > ancestor.len()
            && id.starts_with(ancestor)
            && id.as_bytes()[ancestor.len()] == b'/')
}

/// One terminal's OSC 7501 records. Mutators return whether anything changed.
#[derive(Debug, Default)]
pub struct ProgramStatusRecordSet {
    /// Ordered oldest-update-first; every write removes and pushes to back.
    records: VecDeque<StoredRecord>,
}

impl ProgramStatusRecordSet {
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    pub fn apply(&mut self, report: ProgramStatusReport) -> bool {
        let key = report.id.as_deref().unwrap_or("");
        let state = match report.state {
            ProgramStatusReportState::Clear => {
                if report.id.is_none() {
                    return self.reset();
                }
                let before = self.records.len();
                self.records
                    .retain(|r| r.key.is_empty() || !is_at_or_beneath(&r.key, key));
                return self.records.len() != before;
            }
            ProgramStatusReportState::State(s) => s,
        };

        let key_owned = key.to_owned();
        if let Some(pos) = self.records.iter().position(|r| r.key == key_owned) {
            self.records.remove(pos);
        }
        if self.records.len() >= PROGRAM_STATUS_MAX_RECORDS {
            self.records.pop_front();
        }
        self.records.push_back(StoredRecord {
            key: key_owned,
            id: report.id,
            state,
            kind: report.kind,
            progress: report.progress,
            own_app: report.app,
            title: report.title,
            msg: report.msg,
        });
        true
    }

    /// The program ended (OSC 133 A): drop records that do not outlive the program.
    pub fn end_program(&mut self) -> bool {
        let before = self.records.len();
        self.records.retain(|r| r.state.outlives_program());
        self.records.len() != before
    }

    /// RIS or a root `clear`: every record goes.
    pub fn reset(&mut self) -> bool {
        let changed = !self.records.is_empty();
        self.records.clear();
        changed
    }

    #[must_use]
    pub fn root(&self) -> Option<ProgramStatusRecord> {
        self.records
            .iter()
            .find(|r| r.key.is_empty())
            .map(|r| self.resolve(r))
    }

    /// Non-root records, oldest update first.
    #[must_use]
    pub fn descendants(&self) -> Vec<ProgramStatusRecord> {
        self.records
            .iter()
            .filter(|r| !r.key.is_empty())
            .map(|r| self.resolve(r))
            .collect()
    }

    #[must_use]
    pub fn has_descendants(&self) -> bool {
        self.records.iter().any(|r| !r.key.is_empty())
    }

    fn resolve(&self, stored: &StoredRecord) -> ProgramStatusRecord {
        let app = stored
            .own_app
            .clone()
            .or_else(|| self.inherited_app(&stored.key));
        ProgramStatusRecord {
            id: stored.id.clone(),
            state: stored.state,
            kind: stored.kind,
            progress: stored.progress,
            app,
            title: stored.title.clone(),
            msg: stored.msg.clone(),
        }
    }

    fn inherited_app(&self, key: &str) -> Option<String> {
        let mut cursor = key;
        while !cursor.is_empty() {
            cursor = cursor.rsplit_once('/').map_or("", |(parent, _)| parent);
            if let Some(app) = self
                .records
                .iter()
                .find(|r| r.key == cursor)
                .and_then(|r| r.own_app.as_ref())
            {
                return Some(app.clone());
            }
        }
        None
    }
}
