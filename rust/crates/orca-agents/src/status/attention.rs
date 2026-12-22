//! Local terminal attention policy, acknowledgement, auto-ack rules, and unread badge counts.
//!
//! Mirrors `src/renderer/src/attention/{agent-attention-policy,agent-attention-acknowledgement,agent-auto-ack-*,on-screen-attention-scan,unread/unread-badge-count}.ts`
//! scoped to local terminals.

use std::collections::{HashMap, HashSet};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum AgentAttentionUnreadReason {
    Done,
    NeedsInput,
    Error,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TerminalAttentionSubject {
    pub workspace_id: String,
    pub tab_id: u64,
    pub pane_key: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AgentAttentionRequest {
    pub subject: TerminalAttentionSubject,
    pub reason: AgentAttentionUnreadReason,
    pub settles_turn: bool,
    pub has_fresh_activity_evidence: bool,
    pub workspace_muted: bool,
    pub has_live_session: bool,
    pub workspace_is_active: bool,
    /// True only when this terminal is on screen inside a focused window.
    pub surface_is_viewed: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AgentAttentionUnreadWrite {
    pub workspace_id: String,
    pub pane_key: String,
    pub tab_id: u64,
    pub reason: AgentAttentionUnreadReason,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AgentAttentionDeliveryRequest {
    pub workspace_id: String,
    pub pane_key: String,
    pub tab_id: u64,
    pub workspace_is_active: bool,
    pub reason: AgentAttentionUnreadReason,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AgentAttentionSuppressionCause {
    MutedWorkspace,
    NoLiveSession,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AgentAttentionDecision {
    Suppressed(AgentAttentionSuppressionCause),
    Admitted {
        unread: Option<AgentAttentionUnreadWrite>,
        delivery: AgentAttentionDeliveryRequest,
    },
}

/// Viewed surfaces may deliver attention (so notification gate applies `suppress_when_focused`)
/// but receive no unread marker.
#[must_use]
pub fn resolve_agent_attention(request: &AgentAttentionRequest) -> AgentAttentionDecision {
    if request.workspace_muted {
        return AgentAttentionDecision::Suppressed(AgentAttentionSuppressionCause::MutedWorkspace);
    }
    if !request.has_live_session && !request.has_fresh_activity_evidence {
        return AgentAttentionDecision::Suppressed(AgentAttentionSuppressionCause::NoLiveSession);
    }
    let delivery = AgentAttentionDeliveryRequest {
        workspace_id: request.subject.workspace_id.clone(),
        pane_key: request.subject.pane_key.clone(),
        tab_id: request.subject.tab_id,
        workspace_is_active: request.workspace_is_active,
        reason: request.reason,
    };
    if !request.settles_turn {
        return AgentAttentionDecision::Admitted {
            unread: None,
            delivery,
        };
    }
    let unread = if request.surface_is_viewed {
        None
    } else {
        Some(AgentAttentionUnreadWrite {
            workspace_id: request.subject.workspace_id.clone(),
            pane_key: request.subject.pane_key.clone(),
            tab_id: request.subject.tab_id,
            reason: request.reason,
        })
    };
    AgentAttentionDecision::Admitted { unread, delivery }
}

/// A turn is unread until acknowledged at or after its start; with no turn there is nothing to read.
#[must_use]
pub const fn is_agent_turn_unacknowledged(
    acknowledged_at_ms: i64,
    turn_started_at_ms: Option<i64>,
) -> bool {
    match turn_started_at_ms {
        Some(ts) => acknowledged_at_ms < ts,
        None => false,
    }
}

/// Pure acknowledgement bookkeeping for local terminals.
#[derive(Debug, Default)]
pub struct LocalAttentionLedger {
    live_turns: HashMap<String, i64>,
    acknowledged_at: HashMap<String, i64>,
    unread: HashMap<String, AgentAttentionUnreadWrite>,
    workspace_archived: HashSet<String>,
    workspace_muted: HashSet<String>,
}

impl LocalAttentionLedger {
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    pub fn set_workspace_muted(&mut self, workspace_id: &str, muted: bool) {
        if muted {
            self.workspace_muted.insert(workspace_id.to_owned());
        } else {
            self.workspace_muted.remove(workspace_id);
        }
    }

    pub fn set_workspace_archived(&mut self, workspace_id: &str, archived: bool) {
        if archived {
            self.workspace_archived.insert(workspace_id.to_owned());
        } else {
            self.workspace_archived.remove(workspace_id);
        }
    }

    #[must_use]
    pub fn is_workspace_muted(&self, workspace_id: &str) -> bool {
        self.workspace_muted.contains(workspace_id)
    }

    /// Record a live turn start timestamp for acknowledgement checks.
    pub fn record_turn_started(&mut self, pane_key: &str, turn_started_at_ms: i64) {
        self.live_turns
            .insert(pane_key.to_owned(), turn_started_at_ms);
    }

    /// Apply an admitted attention decision. Returns `true` if unread state changed.
    pub fn apply_decision(&mut self, decision: &AgentAttentionDecision) -> bool {
        let AgentAttentionDecision::Admitted {
            unread: Some(write),
            ..
        } = decision
        else {
            return false;
        };
        if self.unread.get(&write.pane_key) == Some(write) {
            return false;
        }
        self.unread.insert(write.pane_key.clone(), write.clone());
        true
    }

    /// Acknowledge a viewed subject (on screen in a focused window).
    /// Returns `true` if unread or acknowledgement state changed.
    pub fn acknowledge_viewed(&mut self, pane_key: &str) -> bool {
        let mut changed = self.unread.remove(pane_key).is_some();
        if let Some(&turn_started) = self.live_turns.get(pane_key) {
            let prev = self
                .acknowledged_at
                .get(pane_key)
                .copied()
                .unwrap_or(i64::MIN);
            if prev < turn_started {
                self.acknowledged_at
                    .insert(pane_key.to_owned(), turn_started);
                changed = true;
            }
        }
        changed
    }

    /// Auto-acknowledge every on-screen pane key when the window is focused.
    /// Returns the workspace IDs whose unread state changed.
    pub fn scan_on_screen(
        &mut self,
        window_focused: bool,
        on_screen_pane_keys: &[String],
    ) -> Vec<String> {
        if !window_focused {
            return Vec::new();
        }
        let mut affected = Vec::new();
        for key in on_screen_pane_keys {
            let ws_id = self.unread.get(key).map(|u| u.workspace_id.clone());
            if self.acknowledge_viewed(key)
                && let Some(ws) = ws_id
                && !affected.contains(&ws)
            {
                affected.push(ws);
            }
        }
        affected
    }

    /// Clears all state for one terminal/pane (exit, agent exit, close tab).
    /// Returns the workspace ID if it had unread state.
    pub fn clear_pane(&mut self, pane_key: &str) -> Option<String> {
        self.live_turns.remove(pane_key);
        self.acknowledged_at.remove(pane_key);
        self.unread.remove(pane_key).map(|u| u.workspace_id)
    }

    /// Clears all state for a removed workspace.
    pub fn clear_workspace(&mut self, workspace_id: &str) {
        self.workspace_archived.remove(workspace_id);
        self.workspace_muted.remove(workspace_id);
        let removed_keys: Vec<String> = self
            .unread
            .iter()
            .filter(|(_, u)| u.workspace_id == workspace_id)
            .map(|(k, _)| k.clone())
            .collect();
        for key in removed_keys {
            self.unread.remove(&key);
            self.live_turns.remove(&key);
            self.acknowledged_at.remove(&key);
        }
    }

    /// Unread pane keys shown by `tabs` of one workspace; includes panes whose agent has exited.
    #[must_use]
    pub fn unread_on_tabs(&self, workspace_id: &str, tabs: &HashSet<u64>) -> Vec<String> {
        self.unread
            .values()
            .filter(|u| u.workspace_id == workspace_id && tabs.contains(&u.tab_id))
            .map(|u| u.pane_key.clone())
            .collect()
    }

    #[must_use]
    pub fn is_pane_unread(&self, pane_key: &str) -> bool {
        self.unread.contains_key(pane_key)
    }

    /// Unread count for a single workspace (archived workspaces count as 0).
    #[must_use]
    pub fn workspace_unread_count(&self, workspace_id: &str) -> usize {
        if self.workspace_archived.contains(workspace_id) {
            return 0;
        }
        self.unread
            .values()
            .filter(|u| u.workspace_id == workspace_id)
            .count()
    }

    /// Dock badge count: number of distinct non-archived workspaces with unread attention
    /// (mirrors `unread-badge-count.ts`).
    #[must_use]
    pub fn dock_badge_count(&self) -> usize {
        let mut workspaces = HashSet::new();
        for u in self.unread.values() {
            if !self.workspace_archived.contains(&u.workspace_id) {
                workspaces.insert(u.workspace_id.as_str());
            }
        }
        workspaces.len()
    }
}
