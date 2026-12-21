//! Terminal, PTY metadata, session tab, and quick-command wire models.

use std::collections::BTreeMap;

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::Value;

use super::host::RuntimeListingHostScope;
use crate::{HostId, PtyId, TabId, WorktreeId};

use super::deserialize_present_nullable;

/// Reason a terminal exit cause is unknown (`src/shared/terminal/pty/lifecycle/terminal-exit-cause.ts`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum TerminalExitUnknownReason {
    StopUnverified,
    HostLost,
    HostStatusUnavailable,
    CauseUnreported,
}

/// Observed terminal exit cause.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum TerminalExitCause {
    OperatorClose,
    Signaled {
        signal: i32,
    },
    #[serde(rename_all = "camelCase")]
    Exited {
        exit_code: i32,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        initial_output_diagnostic: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        wsl_shell_reported_exit: Option<bool>,
    },
    Unknown {
        reason: TerminalExitUnknownReason,
    },
}

/// Host liveness verdict for a PTY (`src/shared/terminal/pty/lifecycle/pty-liveness-verdict.ts`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "status", rename_all = "snake_case")]
pub enum PtyLivenessVerdict {
    #[serde(rename_all = "camelCase")]
    Exited {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        incarnation_id: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        cause: Option<TerminalExitCause>,
    },
    #[serde(rename_all = "camelCase")]
    Live {
        pty_ids: Vec<PtyId>,
    },
    Unverifiable {
        reason: String,
    },
}

/// Summary metadata for a live or orphaned terminal/PTY (`runtime-terminal-contracts.ts`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct RuntimeTerminalSummary {
    pub handle: String,
    pub pty_id: Option<PtyId>,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "deserialize_present_nullable"
    )]
    pub incarnation_id: Option<Option<String>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub orphaned: Option<bool>,
    pub worktree_id: WorktreeId,
    pub worktree_path: String,
    pub branch: String,
    pub tab_id: TabId,
    pub leaf_id: String,
    pub title: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pane_title: Option<String>,
    pub connected: bool,
    pub writable: bool,
    pub last_output_at: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub preview: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub exit_cause: Option<TerminalExitCause>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub execution_host_id: Option<HostId>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub verdict: Option<String>,
    #[serde(flatten)]
    pub extra: BTreeMap<String, Value>,
}

/// Tab entry returned by `session.tabs.list` and `session.tabs.createTerminal`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct SessionTabSummary {
    pub id: TabId,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub is_active: Option<bool>,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "deserialize_present_nullable"
    )]
    pub terminal: Option<Option<String>>,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "deserialize_present_nullable"
    )]
    pub pty_id: Option<Option<PtyId>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub leaf_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    #[serde(rename = "type", default, skip_serializing_if = "Option::is_none")]
    pub tab_type: Option<String>,
    #[serde(flatten)]
    pub extra: BTreeMap<String, Value>,
}

/// Response payload for `session.tabs.list`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct SessionTabsListResult {
    pub tabs: Vec<SessionTabSummary>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub worktree: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub publication_epoch: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub snapshot_version: Option<u64>,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "deserialize_present_nullable"
    )]
    pub active_tab_id: Option<Option<TabId>>,
    #[serde(flatten)]
    pub extra: BTreeMap<String, Value>,
}

/// Response payload for `session.tabs.createTerminal`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct SessionTabCreateResult {
    pub tab: SessionTabSummary,
    #[serde(flatten)]
    pub extra: BTreeMap<String, Value>,
}

/// Response payload for `terminal.read`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct TerminalReadResult {
    pub terminal: RuntimeTerminalRead,
}

/// Receipt inside `terminal.send` responses.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct TerminalSendReceipt {
    pub accepted: bool,
    #[serde(flatten)]
    pub extra: BTreeMap<String, Value>,
}

/// Response payload for `terminal.send`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct TerminalSendResult {
    pub send: TerminalSendReceipt,
}

/// Response payload for `terminal.setDisplayMode`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct TerminalDisplayModeResult {
    pub mode: String,
}

/// Response payload for `settings.getTerminalQuickCommands`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct TerminalQuickCommandsResult {
    pub terminal_quick_commands: Vec<TerminalQuickCommand>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct RuntimeTerminalListResult {
    pub terminals: Vec<RuntimeTerminalSummary>,
    pub total_count: u64,
    pub truncated: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub host_scope: Option<RuntimeListingHostScope>,
    #[serde(flatten)]
    pub extra: BTreeMap<String, Value>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct RuntimeTerminalRead {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub handle: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub status: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tail: Option<Vec<String>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub truncated: Option<bool>,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "deserialize_present_nullable"
    )]
    pub next_cursor: Option<Option<String>>,
    #[serde(flatten)]
    pub extra: BTreeMap<String, Value>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct TerminalQuickCommand {
    pub id: String,
    pub label: String,
    #[serde(flatten)]
    pub body: QuickCommandBody,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(untagged)]
pub enum QuickCommandBody {
    Command {
        command: String,
        #[serde(rename = "appendEnter")]
        append_enter: bool,
        #[serde(flatten)]
        extra: BTreeMap<String, Value>,
    },
    Agent {
        agent: String,
        prompt: String,
        #[serde(flatten)]
        extra: BTreeMap<String, Value>,
    },
}
