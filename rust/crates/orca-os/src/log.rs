//! Structured logging (T04): `tracing` into a rolling file through a bounded
//! queue that drops the oldest lines on flood, so callers never block on disk.

use std::collections::VecDeque;
use std::fmt;
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Condvar, Mutex, MutexGuard};
use std::thread::JoinHandle;

use tracing::{Event, Subscriber};
use tracing_appender::rolling::{RollingFileAppender, Rotation};
use tracing_subscriber::EnvFilter;
use tracing_subscriber::fmt::format::{self, FormatEvent, FormatFields, Writer};
use tracing_subscriber::fmt::{FmtContext, MakeWriter};
use tracing_subscriber::registry::LookupSpan;
use tracing_subscriber::util::SubscriberInitExt;

pub const DEFAULT_QUEUE_LINES: usize = 8192;
const LOG_FILE_PREFIX: &str = "orca.log";

/// Where the process runs relative to the user's machine; tags every line.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HostKind {
    Local,
    Ssh,
    Wsl,
}

impl HostKind {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Local => "local",
            Self::Ssh => "ssh",
            Self::Wsl => "wsl",
        }
    }
}

/// Telemetry stub: the real client (T04 follow-up) implements this.
pub trait TelemetrySink: Send + Sync {
    fn record(&self, event: &str, properties: &[(&str, &str)]);
}

/// Default sink while telemetry is out of scope.
pub struct NoopTelemetry;

impl TelemetrySink for NoopTelemetry {
    fn record(&self, _event: &str, _properties: &[(&str, &str)]) {}
}

#[derive(Debug, thiserror::Error)]
pub enum LogError {
    #[error("no log directory available on this platform")]
    NoLogDir,
    #[error("cannot create log directory: {0}")]
    CreateDir(#[source] io::Error),
    #[error("cannot open log file: {0}")]
    OpenFile(String),
    #[error("cannot start log writer thread: {0}")]
    Spawn(#[source] io::Error),
    #[error("a global tracing subscriber is already set")]
    AlreadyInitialized,
}

#[derive(Debug, Clone)]
pub struct LogConfig {
    pub dir: PathBuf,
    pub host_kind: HostKind,
    pub queue_lines: usize,
    /// `EnvFilter` directives; falls back to `RUST_LOG`, then `info`.
    pub filter: Option<String>,
}

impl LogConfig {
    pub fn new(dir: PathBuf, host_kind: HostKind) -> Self {
        Self {
            dir,
            host_kind,
            queue_lines: DEFAULT_QUEUE_LINES,
            filter: None,
        }
    }
}

/// Per-OS log directory (`~/Library/Logs/orca`, `$XDG_STATE_HOME/orca/logs`, `%LOCALAPPDATA%\orca\logs`).
pub fn default_log_dir() -> Option<PathBuf> {
    let dirs = directories::ProjectDirs::from("", "", "orca")?;
    if cfg!(target_os = "macos") {
        let home = directories::BaseDirs::new()?.home_dir().to_path_buf();
        return Some(home.join("Library").join("Logs").join("orca"));
    }
    let base = dirs
        .state_dir()
        .unwrap_or_else(|| dirs.data_local_dir())
        .to_path_buf();
    Some(base.join("logs"))
}

struct QueueState {
    lines: VecDeque<Vec<u8>>,
    closed: bool,
    dropped: u64,
}

struct Queue {
    state: Mutex<QueueState>,
    ready: Condvar,
    cap: usize,
}

impl Queue {
    fn lock(&self) -> MutexGuard<'_, QueueState> {
        // A poisoned lock only means a panic elsewhere; the queue data stays valid.
        self.state.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn push(&self, line: Vec<u8>) {
        let mut s = self.lock();
        if s.closed {
            return;
        }
        if s.lines.len() >= self.cap {
            s.lines.pop_front();
            s.dropped += 1;
        }
        let was_empty = s.lines.is_empty();
        s.lines.push_back(line);
        drop(s);
        if was_empty {
            self.ready.notify_one();
        }
    }
}

/// Collects one formatted event and enqueues it on drop.
pub struct LineWriter {
    queue: Arc<Queue>,
    buf: Vec<u8>,
}

impl Write for LineWriter {
    fn write(&mut self, data: &[u8]) -> io::Result<usize> {
        self.buf.extend_from_slice(data);
        Ok(data.len())
    }
    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

impl Drop for LineWriter {
    fn drop(&mut self) {
        if !self.buf.is_empty() {
            self.queue.push(std::mem::take(&mut self.buf));
        }
    }
}

/// `MakeWriter` that feeds the drop-oldest queue.
#[derive(Clone)]
pub struct QueueWriter {
    queue: Arc<Queue>,
}

impl<'a> MakeWriter<'a> for QueueWriter {
    type Writer = LineWriter;
    fn make_writer(&'a self) -> LineWriter {
        LineWriter {
            queue: Arc::clone(&self.queue),
            buf: Vec::with_capacity(160),
        }
    }
}

/// Flushes and joins the writer thread on drop. Keep it alive for the process lifetime.
pub struct LogGuard {
    queue: Arc<Queue>,
    thread: Option<JoinHandle<()>>,
}

impl LogGuard {
    /// Lines discarded so far because the queue was full.
    pub fn dropped_lines(&self) -> u64 {
        self.queue.lock().dropped
    }
}

impl Drop for LogGuard {
    fn drop(&mut self) {
        self.queue.lock().closed = true;
        self.queue.ready.notify_all();
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
    }
}

fn drain_loop(queue: &Queue, mut out: impl Write) {
    let mut reported = 0u64;
    loop {
        let (batch, dropped, closed) = {
            let mut s = queue.lock();
            while s.lines.is_empty() && !s.closed {
                s = queue.ready.wait(s).unwrap_or_else(|e| e.into_inner());
            }
            (std::mem::take(&mut s.lines), s.dropped, s.closed)
        };
        for line in &batch {
            let _ = out.write_all(line);
        }
        if dropped > reported {
            let _ = writeln!(out, "orca-log: dropped {} oldest lines", dropped - reported);
            reported = dropped;
        }
        let _ = out.flush();
        if closed && batch.is_empty() {
            return;
        }
    }
}

/// Builds the queue + writer thread over any sink. Exposed for tests and benchmarks.
pub fn queue_writer<W: Write + Send + 'static>(
    out: W,
    cap: usize,
) -> Result<(QueueWriter, LogGuard), LogError> {
    let queue = Arc::new(Queue {
        state: Mutex::new(QueueState {
            lines: VecDeque::new(),
            closed: false,
            dropped: 0,
        }),
        ready: Condvar::new(),
        cap: cap.max(1),
    });
    let q = Arc::clone(&queue);
    let thread = std::thread::Builder::new()
        .name("orca-log".into())
        .spawn(move || drain_loop(&q, io::BufWriter::new(out)))
        .map_err(LogError::Spawn)?;
    Ok((
        QueueWriter {
            queue: Arc::clone(&queue),
        },
        LogGuard {
            queue,
            thread: Some(thread),
        },
    ))
}

/// Prefixes each line with `host=<kind>` then delegates to the default format.
pub struct HostTagged {
    kind: HostKind,
    inner: format::Format,
}

impl HostTagged {
    pub fn new(kind: HostKind) -> Self {
        Self {
            kind,
            inner: format::format().with_ansi(false),
        }
    }
}

impl<S, N> FormatEvent<S, N> for HostTagged
where
    S: Subscriber + for<'a> LookupSpan<'a>,
    N: for<'a> FormatFields<'a> + 'static,
{
    fn format_event(
        &self,
        ctx: &FmtContext<'_, S, N>,
        mut writer: Writer<'_>,
        event: &Event<'_>,
    ) -> fmt::Result {
        write!(writer, "host={} ", self.kind.as_str())?;
        self.inner.format_event(ctx, writer, event)
    }
}

fn rolling_appender(dir: &Path) -> Result<RollingFileAppender, LogError> {
    std::fs::create_dir_all(dir).map_err(LogError::CreateDir)?;
    RollingFileAppender::builder()
        .rotation(Rotation::DAILY)
        .filename_prefix(LOG_FILE_PREFIX)
        .max_log_files(14)
        .build(dir)
        .map_err(|e| LogError::OpenFile(e.to_string()))
}

/// Installs the global subscriber. Hold the returned guard until exit.
pub fn init(config: LogConfig) -> Result<LogGuard, LogError> {
    let appender = rolling_appender(&config.dir)?;
    let (writer, guard) = queue_writer(appender, config.queue_lines)?;
    let filter = match config.filter {
        Some(d) => EnvFilter::new(d),
        None => EnvFilter::try_from_default_env().unwrap_or_else(|_| EnvFilter::new("info")),
    };
    tracing_subscriber::fmt()
        .with_env_filter(filter)
        .with_writer(writer)
        .event_format(HostTagged::new(config.host_kind))
        .finish()
        .try_init()
        .map_err(|_| LogError::AlreadyInitialized)?;
    Ok(guard)
}

/// [`init`] with the per-OS default directory.
pub fn init_default(host_kind: HostKind) -> Result<LogGuard, LogError> {
    let dir = default_log_dir().ok_or(LogError::NoLogDir)?;
    init(LogConfig::new(dir, host_kind))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::time::Instant;

    #[derive(Clone, Default)]
    struct Sink(Arc<Mutex<Vec<u8>>>);
    impl Write for Sink {
        fn write(&mut self, d: &[u8]) -> io::Result<usize> {
            self.0.lock().unwrap().extend_from_slice(d);
            Ok(d.len())
        }
        fn flush(&mut self) -> io::Result<()> {
            Ok(())
        }
    }

    /// Blocks the writer thread until released, so the queue can fill.
    struct Gated(Sink, Arc<AtomicBool>);
    impl Write for Gated {
        fn write(&mut self, d: &[u8]) -> io::Result<usize> {
            while !self.1.load(Ordering::Acquire) {
                std::thread::yield_now();
            }
            self.0.write(d)
        }
        fn flush(&mut self) -> io::Result<()> {
            Ok(())
        }
    }

    fn subscriber(w: QueueWriter, kind: HostKind) -> impl Subscriber + Send + Sync {
        tracing_subscriber::fmt()
            .with_writer(w)
            .event_format(HostTagged::new(kind))
            .finish()
    }

    #[test]
    fn flood_drops_oldest_and_never_blocks() {
        let sink = Sink::default();
        let open = Arc::new(AtomicBool::new(false));
        let (w, guard) = queue_writer(Gated(sink.clone(), open.clone()), 4).unwrap();
        tracing::subscriber::with_default(subscriber(w, HostKind::Ssh), || {
            for i in 0..100 {
                tracing::info!("line-{i}");
            }
        });
        open.store(true, Ordering::Release);
        let dropped = guard.dropped_lines();
        drop(guard);
        let text = String::from_utf8(sink.0.lock().unwrap().clone()).unwrap();
        assert!(dropped >= 90, "dropped={dropped}");
        assert!(text.contains("line-99"), "newest line must survive");
        assert!(!text.contains("line-90\n"), "oldest line must be dropped");
        assert!(text.contains("host=ssh "));
        assert!(text.contains("orca-log: dropped"));
    }

    #[test]
    fn init_writes_tagged_lines_to_rolling_file() {
        let dir = tempfile::tempdir().unwrap();
        let appender = rolling_appender(dir.path()).unwrap();
        let (w, guard) = queue_writer(appender, 64).unwrap();
        tracing::subscriber::with_default(subscriber(w, HostKind::Wsl), || {
            tracing::warn!("hello-file");
        });
        drop(guard);
        let entry = std::fs::read_dir(dir.path())
            .unwrap()
            .next()
            .unwrap()
            .unwrap();
        let text = std::fs::read_to_string(entry.path()).unwrap();
        assert!(text.contains("host=wsl ") && text.contains("hello-file"));
    }

    /// Run with `cargo test --release -p orca-os -- --ignored log_throughput`.
    #[test]
    #[ignore = "benchmark"]
    fn log_throughput() {
        let dir = tempfile::tempdir().unwrap();
        let (w, guard) =
            queue_writer(rolling_appender(dir.path()).unwrap(), DEFAULT_QUEUE_LINES).unwrap();
        let n = 1_000_000u32;
        let start = Instant::now();
        tracing::subscriber::with_default(subscriber(w, HostKind::Local), || {
            for i in 0..n {
                tracing::info!(i, "benchmark line with a typical payload size");
            }
        });
        let dropped = guard.dropped_lines();
        drop(guard);
        let secs = start.elapsed().as_secs_f64();
        let rate = (f64::from(n) - dropped as f64) / secs;
        eprintln!("log throughput: {rate:.0} lines/s, {dropped} dropped");
        assert!(rate >= 200_000.0, "rate={rate}");
    }
}
