//! Typed host-qualified identifiers matching `src/shared/` composers byte-for-byte.

mod host;
mod percent;
mod terminal;
mod workspace;

use thiserror::Error;

pub use host::{
    ALL_EXECUTION_HOSTS_SCOPE, HostId, HostIdKind, LOCAL_EXECUTION_HOST_ID,
    MACHINE_SSH_TARGET_ID_PREFIX, ParsedHostId, RUNTIME_OWNED_SSH_TARGET_ID_PREFIX,
    UNRESOLVED_OWNER_HOST_ID, is_native_local_location, is_owned_ssh_target_id,
    is_runtime_owned_ssh_target_id, normalize_host_part,
};
pub use terminal::{
    HOST_TERMINAL_SURFACE_SEPARATOR, PTY_SESSION_ID_SEPARATOR, PaneId, PaneKey, ParsedRemotePtyId,
    ParsedSshPtyId, PtyId, SessionId, TabId, WEB_TERMINAL_SURFACE_TAB_PREFIX,
};
pub use workspace::{
    FOLDER_WORKSPACE_INSTANCE_SEPARATOR, HostScopedWorktreeKey, OWNER_VIEW_ACCOUNT,
    ParsedSharedFolderWorkspaceId, ParsedWorktreeId, PersonWorkspaceKey, PersonWorkspaceRef,
    ProjectId, WORKTREE_ID_SEPARATOR, WorkspaceId, WorkspaceKind, WorktreeId,
    windows_drive_separator_key,
};

/// Error returned when parsing a typed identifier fails.
#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum IdParseError {
    #[error("invalid execution host id: {0}")]
    InvalidHostId(String),
    #[error("unresolved owner host id is not routable")]
    UnresolvedOwnerHost,
    #[error("invalid project id: {0}")]
    InvalidProjectId(String),
    #[error("invalid worktree id: {0}")]
    InvalidWorktreeId(String),
    #[error("invalid host-scoped worktree key: {0}")]
    InvalidHostScopedWorktreeKey(String),
    #[error("invalid workspace id: {0}")]
    InvalidWorkspaceId(String),
    #[error("invalid tab id: {0}")]
    InvalidTabId(String),
    #[error("invalid pane id (expected lowercase UUID v1-v5): {0}")]
    InvalidPaneId(String),
    #[error("invalid pane key: {0}")]
    InvalidPaneKey(String),
    #[error("invalid pty id: {0}")]
    InvalidPtyId(String),
    #[error("pty id {pty_id} belongs to SSH connection \"{owner}\", expected \"{expected}\"")]
    SshPtyConnectionMismatch {
        pty_id: String,
        owner: String,
        expected: String,
    },
    #[error("invalid session id: {0}")]
    InvalidSessionId(String),
    #[error("invalid person workspace key: {0}")]
    InvalidPersonWorkspaceKey(String),
    #[error("invalid shared folder workspace id: {0}")]
    InvalidSharedFolderWorkspaceId(String),
}
