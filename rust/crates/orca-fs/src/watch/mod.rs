//! In-process file watcher reusing `native/orca-sidecar` filter and cache design (T25).
//!
//! `native/orca-sidecar` is kept untouched so its standalone binary build and tests continue
//! working without cross-branch edits; the engine filter, FIFO path cache, coalescing semantics,
//! and bounded queue design live here with shared per-root OS watches via `WatchManager`.

pub mod filter;
pub mod manager;
pub(crate) mod path_cache;
pub mod types;

pub use filter::{WatchFilter, paths_equal_clean, root_dedupe_key, strip_prefix_clean};
pub use manager::{WatchManager, WatchSubscription};
pub use types::{
    DEFAULT_COALESCE_WINDOW_MS, DEFAULT_MAX_EVENTS_PER_BATCH, DeliveryHealthState,
    FileWatchEventBuffer, FsChangeEvent, FsChangeKind, FsChangedPayload,
    MAX_BUFFERED_FILE_WATCH_EVENTS, MAX_PENDING_EVENT_BATCHES, WATCH_BATCH_INTERVAL_MS,
    WATCH_BATCH_LEADING_MS, WATCHER_IGNORE_DIRS, WatchError, WatchMode, WatchOptions,
    watch_batch_flush_delay_ms,
};
