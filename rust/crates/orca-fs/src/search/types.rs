use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use serde::{Deserialize, Serialize};
use tokio::sync::Notify;

// TODO(T02): move to orca-core
pub const DEFAULT_SEARCH_MAX_RESULTS: usize = 2000;
pub const SEARCH_TIMEOUT_MS: u64 = 15_000;
pub const QUICK_OPEN_TIMEOUT_MS: u64 = 10_000;
pub const QUICK_OPEN_LISTING_MAX_RESULTS: usize = 20_001;
pub const FILE_INVENTORY_MAX_BYTES: usize = 64 * 1024 * 1024;
pub const FILE_INVENTORY_MAX_PATH_BYTES: usize = 64 * 1024;
pub const SEARCH_MAX_FILE_SIZE_MB: usize = 5;
pub const SEARCH_SUBPROCESS_MAX_LINE_BYTES: usize = 64 * 1024 * 1024;
pub const MAX_LINE_CONTENT_LENGTH: usize = 500;

// TODO(T02): move to orca-core
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SearchMatch {
    pub line: u64,
    pub column: usize,
    pub match_length: usize,
    pub line_content: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub display_column: Option<usize>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub display_match_length: Option<usize>,
}

// TODO(T02): move to orca-core
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SearchFileResult {
    pub file_path: String,
    pub relative_path: String,
    pub matches: Vec<SearchMatch>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub match_count: Option<usize>,
}

// TODO(T02): move to orca-core
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SearchResult {
    pub files: Vec<SearchFileResult>,
    pub total_matches: usize,
    pub truncated: bool,
}

// TODO(T02): move to orca-core
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum SearchLane {
    Sidebar,
    Navigation,
    QuickOpen,
}

// TODO(T02): move to orca-core
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SearchOptions {
    pub query: String,
    pub root_path: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub case_sensitive: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub whole_word: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub use_regex: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub include_pattern: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub exclude_pattern: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub max_results: Option<usize>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub search_lane: Option<SearchLane>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct QuickOpenListOptions {
    pub root_path: PathBuf,
    pub exclude_paths: Vec<String>,
    pub max_results: Option<usize>,
    pub max_serialized_bytes: Option<usize>,
    pub include_ignored: Option<bool>,
    pub follow_symlinks: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct QuickOpenFilePathSearchResult {
    pub paths: Vec<String>,
    pub total_count: usize,
    pub truncated: bool,
}

#[derive(Clone, Default)]
pub struct CancelToken {
    cancelled: Arc<AtomicBool>,
    notify: Arc<Notify>,
}

impl CancelToken {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn cancel(&self) {
        if !self.cancelled.swap(true, Ordering::SeqCst) {
            self.notify.notify_waiters();
        }
    }

    pub fn is_cancelled(&self) -> bool {
        self.cancelled.load(Ordering::SeqCst)
    }

    pub async fn cancelled(&self) {
        loop {
            let notified = self.notify.notified();
            if self.is_cancelled() {
                return;
            }
            notified.await;
        }
    }
}

#[derive(Debug, thiserror::Error)]
pub enum SearchError {
    #[error("Search cancelled")]
    Cancelled,
    #[error(
        "Orca's bundled search tool (ripgrep) could not start. Reinstall Orca, or allow it in your security software."
    )]
    Unavailable,
    #[error("Search root is not reachable: {0}")]
    MissingCwd(String),
    #[error("rg failed to start ({0})")]
    LaunchFailure(String),
    #[error("Search failed ({code}){detail}")]
    Failed { code: String, detail: String },
    #[error("rg list timed out")]
    Timeout,
    #[error("File listing contains a filename that is too long")]
    FilenameTooLong,
    #[error("WSL filenames containing a backslash cannot be opened through Windows paths")]
    InvalidWslBackslash,
    #[error("File inventory is too large to retain safely. Use a filtered search.")]
    InventoryCapacity,
    #[error("rg exited with code {0}")]
    ExitCode(i32),
    #[error("rg killed by signal {0}")]
    KilledBySignal(i32),
    #[error(transparent)]
    Io(#[from] std::io::Error),
}
