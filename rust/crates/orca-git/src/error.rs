use std::io;
use std::path::PathBuf;

use thiserror::Error;

#[derive(Debug, Error)]
pub enum GitError {
    #[error("git binary not found on PATH")]
    GitNotFound,
    #[error("invalid git revision")]
    InvalidRevision,
    #[error("working directory does not exist: {}", .0.display())]
    MissingCwd(PathBuf),
    #[error("not a git repository: {}", .0.display())]
    NotARepo(PathBuf),
    #[error("git {stream} exceeded {limit} bytes")]
    OutputTooLarge { stream: &'static str, limit: usize },
    #[error("git timed out after {0:?}")]
    TimedOut(std::time::Duration),
    #[error("git call was cancelled")]
    Cancelled,
    #[error("git exited with status {code:?}: {stderr}")]
    Failed { code: Option<i32>, stderr: String },
    #[error("host route is not available: {0}")]
    HostUnavailable(String),
    #[error("failed to run git: {0}")]
    Io(#[from] io::Error),
}
