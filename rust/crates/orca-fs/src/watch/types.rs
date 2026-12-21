//! Event types, ignore defaults, coalescing constants, and bounded buffers for file watching (T25).

use serde::{Deserialize, Serialize};
use thiserror::Error;

/// High-churn directory exclusions matching `src/shared/file-watch/watcher-ignore-dirs.ts`.
/// macOS FSEvents excludes only the first 8 entries daemon-side; append new entries at the end.
pub const WATCHER_IGNORE_DIRS: &[&str] = &[
    ".git",
    "node_modules",
    "dist",
    "build",
    ".next",
    ".cache",
    "target",
    ".venv",
    "__pycache__",
    ".dart_tool",
    ".gradle",
    ".turbo",
    ".jj",
    ".pytest_cache",
    ".codegraph",
];

/// Matches `COALESCE_WINDOW_MS` in `native/orca-sidecar`.
pub const DEFAULT_COALESCE_WINDOW_MS: u64 = 50;
/// Matches `WATCH_BATCH_LEADING_MS` in `src/shared/file-watch/filesystem-watch-batch-window.ts`.
pub const WATCH_BATCH_LEADING_MS: u64 = 75;
/// Matches `WATCH_BATCH_INTERVAL_MS` in `src/shared/file-watch/filesystem-watch-batch-window.ts`.
pub const WATCH_BATCH_INTERVAL_MS: u64 = 100;
/// Matches `MAX_BUFFERED_FILE_WATCH_EVENTS` in `src/shared/file-watch/filesystem-watch-event-buffer.ts`.
pub const MAX_BUFFERED_FILE_WATCH_EVENTS: usize = 5_000;
/// Matches `RUNTIME_FILE_WATCH_EVENT_LIMIT` in `src/main/runtime/files/watch/file-watcher-host.ts`.
pub const DEFAULT_MAX_EVENTS_PER_BATCH: usize = 5_000;
/// Matches `MAX_PENDING_EVENT_BATCHES` in `native/orca-sidecar/src/protocol.rs`.
pub const MAX_PENDING_EVENT_BATCHES: usize = 32;

/// Delay before flushing a batch armed at `now_ms`; `last_flush_at_ms` is 0 before the first flush.
/// Mirrors `watchBatchFlushDelayMs` in `src/shared/file-watch/filesystem-watch-batch-window.ts`.
pub fn watch_batch_flush_delay_ms(
    now_ms: u64,
    last_flush_at_ms: u64,
    leading_ms: u64,
    interval_ms: u64,
) -> u64 {
    let next_due = last_flush_at_ms.saturating_add(interval_ms);
    let wait = next_due.saturating_sub(now_ms);
    interval_ms.min(leading_ms.max(wait))
}

// TODO(T02): move to orca-core
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum FsChangeKind {
    Create,
    Update,
    Delete,
    Rename,
    Overflow,
}

// TODO(T02): move to orca-core
/// Change event matching `src/shared/file-watch/filesystem-change-event.ts`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FsChangeEvent {
    pub kind: FsChangeKind,
    pub absolute_path: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub old_absolute_path: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub is_directory: Option<bool>,
}

impl FsChangeEvent {
    pub fn overflow(absolute_path: impl Into<String>) -> Self {
        Self {
            kind: FsChangeKind::Overflow,
            absolute_path: absolute_path.into(),
            old_absolute_path: None,
            is_directory: None,
        }
    }
}

// TODO(T02): move to orca-core
/// Batched payload matching `FsChangedPayload` in `src/shared/file-watch/filesystem-change-event.ts`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FsChangedPayload {
    pub worktree_path: String,
    pub events: Vec<FsChangeEvent>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub connection_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub resync: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub watch_still_down: Option<bool>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum DeliveryHealthState {
    Healthy,
    Stalled,
    Unknown,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum WatchMode {
    #[default]
    Recursive,
    Shallow,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WatchOptions {
    #[serde(default)]
    pub ignore: Vec<String>,
    #[serde(default)]
    pub ignore_paths: Vec<String>,
    #[serde(default)]
    pub ignore_globs: Vec<String>,
    #[serde(default)]
    pub mode: WatchMode,
    #[serde(default)]
    pub include: Vec<String>,
    #[serde(default)]
    pub include_directory_metadata: bool,
    #[serde(default = "default_max_events_per_batch")]
    pub max_events_per_batch: usize,
    #[serde(default = "default_coalesce_window_ms")]
    pub coalesce_window_ms: u64,
}

fn default_max_events_per_batch() -> usize {
    DEFAULT_MAX_EVENTS_PER_BATCH
}

fn default_coalesce_window_ms() -> u64 {
    DEFAULT_COALESCE_WINDOW_MS
}

impl Default for WatchOptions {
    fn default() -> Self {
        Self {
            ignore: Vec::new(),
            ignore_paths: Vec::new(),
            ignore_globs: Vec::new(),
            mode: WatchMode::Recursive,
            include: Vec::new(),
            include_directory_metadata: true,
            max_events_per_batch: DEFAULT_MAX_EVENTS_PER_BATCH,
            coalesce_window_ms: DEFAULT_COALESCE_WINDOW_MS,
        }
    }
}

impl WatchOptions {
    /// Default workspace watch options using Orca's `WATCHER_IGNORE_DIRS` exclusions.
    pub fn with_default_ignores() -> Self {
        let ignore = WATCHER_IGNORE_DIRS
            .iter()
            .map(|dir| format!("**/{dir}"))
            .collect();
        Self {
            ignore,
            ..Self::default()
        }
    }
}

/// Bounded event buffer collapsing bursts into a single `Overflow` event.
/// Mirrors `FileWatchEventBuffer` in `src/shared/file-watch/filesystem-watch-event-buffer.ts`.
#[derive(Debug)]
pub struct FileWatchEventBuffer {
    events: Vec<FsChangeEvent>,
    max_events: usize,
    overflowed: bool,
}

impl Default for FileWatchEventBuffer {
    fn default() -> Self {
        Self::new(MAX_BUFFERED_FILE_WATCH_EVENTS)
    }
}

impl FileWatchEventBuffer {
    pub fn new(max_events: usize) -> Self {
        Self {
            events: Vec::new(),
            max_events: max_events.max(1),
            overflowed: false,
        }
    }

    pub fn len(&self) -> usize {
        self.events.len()
    }

    pub fn is_empty(&self) -> bool {
        self.events.is_empty()
    }

    pub fn is_overflowed(&self) -> bool {
        self.overflowed
    }

    pub fn push(&mut self, next_events: &[FsChangeEvent]) {
        if next_events.is_empty() || self.overflowed {
            return;
        }
        if let Some(incoming_overflow) = next_events
            .iter()
            .find(|e| e.kind == FsChangeKind::Overflow)
        {
            self.events.clear();
            self.events.push(incoming_overflow.clone());
            self.overflowed = true;
            return;
        }
        if self.events.len().saturating_add(next_events.len()) > self.max_events {
            let root = next_events[0].absolute_path.clone();
            self.events.clear();
            self.events.push(FsChangeEvent::overflow(root));
            self.overflowed = true;
            return;
        }
        self.events.extend_from_slice(next_events);
    }

    pub fn take(&mut self) -> Vec<FsChangeEvent> {
        let out = std::mem::take(&mut self.events);
        self.overflowed = false;
        out
    }

    pub fn clear(&mut self) {
        self.events.clear();
        self.overflowed = false;
    }
}

#[derive(Debug, Error)]
pub enum WatchError {
    #[error("watch directory does not exist: {0}")]
    RootNotFound(String),
    #[error("watch path is not a directory: {0}")]
    NotADirectory(String),
    #[error("invalid watch filter: {0}")]
    InvalidFilter(String),
    #[error("native watcher failed: {0}")]
    Backend(String),
}
