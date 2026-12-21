//! Error mapping from crate-level errors into wire-compatible `orca_rpc::RpcError`.

use orca_fs::search::SearchError;
use orca_git::GitError;
use orca_rpc::RpcError;

pub fn invalid_argument(message: impl Into<String>) -> RpcError {
    RpcError::new("invalid_argument", message)
}

pub fn selector_not_found(message: impl Into<String>) -> RpcError {
    RpcError::new("selector_not_found", message)
}

pub fn forbidden(message: impl Into<String>) -> RpcError {
    RpcError::new("forbidden", message)
}

pub fn not_implemented(method: &str, task: &str) -> RpcError {
    RpcError::new(
        "method_not_supported",
        format!("Method {method} is not yet available (pending {task})"),
    )
}

pub fn runtime_error(message: impl Into<String>) -> RpcError {
    RpcError::new("runtime_error", message)
}

pub fn from_git_error(err: GitError) -> RpcError {
    match err {
        GitError::NotARepo(path) => RpcError::new(
            "invalid_argument",
            format!("Path is not a git repository: {}", path.display()),
        ),
        GitError::InvalidRevision => invalid_argument("Invalid git revision"),
        GitError::Cancelled => RpcError::new("cancelled", "Git command cancelled"),
        GitError::TimedOut { .. } => RpcError::new("runtime_timeout", err.to_string()),
        GitError::Io(io) => from_io_error(io),
        other => runtime_error(other.to_string()),
    }
}

pub fn from_search_error(err: SearchError) -> RpcError {
    match err {
        SearchError::Cancelled => RpcError::new("cancelled", "Search cancelled"),
        SearchError::Timeout => RpcError::new("runtime_timeout", err.to_string()),
        SearchError::MissingCwd(path) => {
            RpcError::new("not_found", format!("Search root is not reachable: {path}"))
        }
        SearchError::Io(io) => from_io_error(io),
        other => runtime_error(other.to_string()),
    }
}

pub fn from_state_error(err: orca_state::Error) -> RpcError {
    match err {
        orca_state::Error::RevisionConflict { .. } => RpcError::new("conflict", err.to_string()),
        orca_state::Error::ReadOnly | orca_state::Error::NewerSchema { .. } => {
            forbidden(err.to_string())
        }
        orca_state::Error::InvalidProfileId(_) | orca_state::Error::InvalidMutation(_) => {
            invalid_argument(err.to_string())
        }
        other => runtime_error(other.to_string()),
    }
}

pub fn from_io_error(err: std::io::Error) -> RpcError {
    match err.kind() {
        std::io::ErrorKind::NotFound => RpcError::new("not_found", err.to_string()),
        std::io::ErrorKind::AlreadyExists => RpcError::new("file_exists", "File already exists"),
        std::io::ErrorKind::PermissionDenied => forbidden(err.to_string()),
        _ => runtime_error(err.to_string()),
    }
}
