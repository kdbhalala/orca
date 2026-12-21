//! Shared domain types, host-qualified IDs, errors, and Phase 1 RPC wire models for Orca.

pub mod envelope;
pub mod error;
pub mod ids;
pub mod models;

pub use envelope::{
    ExpectedRuntimeSource, RpcFailure, RpcFailureMeta, RpcFrame, RpcKeepalive, RpcResponse,
    RpcSuccess, RpcSuccessMeta,
};
pub use error::{
    ClassifiedError, ClassifiedErrorType, RemoteRuntimePairingStage, RpcError,
    has_runtime_rpc_error_code, read_runtime_rpc_error_code, rpc_error_codes,
};
pub use ids::{
    ALL_EXECUTION_HOSTS_SCOPE, FOLDER_WORKSPACE_INSTANCE_SEPARATOR, HostId, HostIdKind,
    HostScopedWorktreeKey, IdParseError, LOCAL_EXECUTION_HOST_ID, MACHINE_SSH_TARGET_ID_PREFIX,
    OWNER_VIEW_ACCOUNT, PTY_SESSION_ID_SEPARATOR, PaneId, PaneKey, ParsedHostId, ParsedRemotePtyId,
    ParsedSharedFolderWorkspaceId, ParsedSshPtyId, ParsedWorktreeId, PersonWorkspaceKey,
    PersonWorkspaceRef, ProjectId, PtyId, RUNTIME_OWNED_SSH_TARGET_ID_PREFIX, SessionId, TabId,
    UNRESOLVED_OWNER_HOST_ID, WORKTREE_ID_SEPARATOR, WorkspaceId, WorkspaceKind, WorktreeId,
    windows_drive_separator_key,
};
