//! Live PTY + `alacritty_terminal::Term` session backing `TerminalView`.
//!
//! One shared single-threaded tokio runtime drives all PTY read/write/resize tasks so
//! opening multiple terminals avoids spawning redundant async runtime pools.

use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::Instant;

use alacritty_terminal::event::{Event, EventListener};
use alacritty_terminal::grid::{Dimensions, Scroll};
use alacritty_terminal::index::{Column, Line, Point, Side};
use alacritty_terminal::selection::{Selection, SelectionType};
use alacritty_terminal::sync::FairMutex;
use alacritty_terminal::term::{Config, Term, TermMode};
use alacritty_terminal::vte::ansi::Processor;
use futures::channel::mpsc as futures_mpsc;
use orca_pty::{PtyEnvOptions, PtyError, PtyOptions, PtySession, ShellRequest};
use orca_terminal::{OscEvent, OscScanner};
use thiserror::Error;
use tokio::sync::mpsc as tokio_mpsc;

pub const DEFAULT_SCROLLBACK: usize = 5_000;
const MIN_COLS: usize = 2;
const MAX_COLS: usize = 1024;
const MIN_ROWS: usize = 1;
const MAX_ROWS: usize = 1024;

#[derive(Debug, Error)]
pub enum TerminalSessionError {
    #[error("failed to launch shell: {0}")]
    Launch(#[from] orca_pty::LaunchError),
    #[error("failed to spawn pty: {0}")]
    Pty(#[from] PtyError),
    #[error("failed to initialize async runtime: {0}")]
    Runtime(#[from] std::io::Error),
}

#[derive(Clone, Copy, Debug)]
pub struct GridSize {
    pub cols: usize,
    pub rows: usize,
}

impl GridSize {
    #[must_use]
    pub fn clamped(cols: usize, rows: usize) -> Self {
        Self {
            cols: cols.clamp(MIN_COLS, MAX_COLS),
            rows: rows.clamp(MIN_ROWS, MAX_ROWS),
        }
    }
}

impl Dimensions for GridSize {
    fn total_lines(&self) -> usize {
        self.rows
    }
    fn screen_lines(&self) -> usize {
        self.rows
    }
    fn columns(&self) -> usize {
        self.cols
    }
}

#[derive(Clone, Default)]
pub struct TermEventProxy {
    replies: Arc<Mutex<Vec<u8>>>,
}

impl TermEventProxy {
    fn take_replies(&self) -> Vec<u8> {
        self.replies
            .lock()
            .map(|mut buf| std::mem::take(&mut *buf))
            .unwrap_or_default()
    }
}

impl EventListener for TermEventProxy {
    fn send_event(&self, event: Event) {
        if let Event::PtyWrite(text) = event
            && let Ok(mut buf) = self.replies.lock()
        {
            buf.extend_from_slice(text.as_bytes());
        }
    }
}

/// Returns the process-wide single-threaded tokio runtime shared by all terminal panes.
fn shared_runtime() -> Result<&'static tokio::runtime::Handle, std::io::Error> {
    static HANDLE: OnceLock<tokio::runtime::Handle> = OnceLock::new();
    if let Some(handle) = HANDLE.get() {
        return Ok(handle);
    }
    let (tx, rx) =
        std::sync::mpsc::sync_channel::<Result<tokio::runtime::Handle, std::io::Error>>(1);
    std::thread::Builder::new()
        .name("orca-term-rt".into())
        .spawn(move || {
            let rt = tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build();
            match rt {
                Ok(rt) => {
                    let _ = tx.send(Ok(rt.handle().clone()));
                    // Park forever so spawned PTY reader/writer tasks stay alive.
                    rt.block_on(std::future::pending::<()>());
                }
                Err(err) => {
                    let _ = tx.send(Err(err));
                }
            }
        })?;
    let handle = rx
        .recv()
        .map_err(|e| std::io::Error::other(format!("runtime thread exited: {e}")))??;
    Ok(HANDLE.get_or_init(|| handle))
}

#[derive(Debug, Default)]
pub struct TerminalMetadata {
    pub title: Option<String>,
    pub cwd: Option<String>,
}

/// Shared terminal state and optional live PTY transport.
pub struct TerminalSession {
    term: Arc<FairMutex<Term<TermEventProxy>>>,
    parser: Arc<Mutex<Processor>>,
    osc: Arc<Mutex<OscScanner>>,
    event_proxy: TermEventProxy,
    metadata: Arc<Mutex<TerminalMetadata>>,
    write_tx: Option<tokio_mpsc::UnboundedSender<Vec<u8>>>,
    resize_tx: Option<tokio_mpsc::UnboundedSender<(u16, u16)>>,
    pty: Option<Arc<PtySession>>,
    bytes_received: Arc<AtomicU64>,
    exited: Arc<AtomicBool>,
    epoch: Instant,
    last_write_nanos: Arc<AtomicU64>,
    notify_rx: Option<futures_mpsc::Receiver<()>>,
    notify_tx: futures_mpsc::Sender<()>,
}

impl TerminalSession {
    /// Creates an offline terminal session suitable for seeded screenshots, tests, and benchmarks.
    #[must_use]
    pub fn headless(cols: usize, rows: usize, scrollback: usize) -> Self {
        let size = GridSize::clamped(cols, rows);
        let config = Config {
            scrolling_history: scrollback.clamp(1_000, 50_000),
            kitty_keyboard: false,
            ..Config::default()
        };
        let event_proxy = TermEventProxy::default();
        let term = Term::new(config, &size, event_proxy.clone());
        let (notify_tx, notify_rx) = futures_mpsc::channel(1);
        Self {
            term: Arc::new(FairMutex::new(term)),
            parser: Arc::new(Mutex::new(Processor::new())),
            osc: Arc::new(Mutex::new(OscScanner::new())),
            event_proxy,
            metadata: Arc::new(Mutex::new(TerminalMetadata::default())),
            write_tx: None,
            resize_tx: None,
            pty: None,
            bytes_received: Arc::new(AtomicU64::new(0)),
            exited: Arc::new(AtomicBool::new(false)),
            epoch: Instant::now(),
            last_write_nanos: Arc::new(AtomicU64::new(0)),
            notify_rx: Some(notify_rx),
            notify_tx,
        }
    }

    /// Spawns a local shell via `orca-pty` using `ShellRequest`.
    pub fn spawn_shell(
        req: &ShellRequest,
        env_opts: &PtyEnvOptions,
        cols: usize,
        rows: usize,
        scrollback: usize,
    ) -> Result<Self, TerminalSessionError> {
        let size = GridSize::clamped(cols, rows);
        let (pty_opts, _startup) =
            PtyOptions::from_shell(req, env_opts, size.cols as u16, size.rows as u16)?;
        Self::spawn_pty(pty_opts, scrollback)
    }

    /// Spawns an explicit `PtyOptions` command through `orca-pty`.
    pub fn spawn_pty(opts: PtyOptions, scrollback: usize) -> Result<Self, TerminalSessionError> {
        let handle = shared_runtime()?;
        let _guard = handle.enter();
        let (pty, mut output) = orca_pty::spawn(&opts)?;

        let mut session = Self::headless(opts.cols as usize, opts.rows as usize, scrollback);
        let (write_tx, mut write_rx) = tokio_mpsc::unbounded_channel::<Vec<u8>>();
        let (resize_tx, mut resize_rx) = tokio_mpsc::unbounded_channel::<(u16, u16)>();
        session.write_tx = Some(write_tx.clone());
        session.resize_tx = Some(resize_tx);
        session.pty = Some(Arc::clone(&pty));

        // Writer task: drains user input and VT reply bytes without blocking GPUI.
        let pty_writer = Arc::clone(&pty);
        handle.spawn(async move {
            while let Some(bytes) = write_rx.recv().await {
                if pty_writer.write(bytes).await.is_err() {
                    break;
                }
            }
        });

        // Resize task: coalesces bursts of window resize events to the latest size.
        let pty_resizer = Arc::clone(&pty);
        handle.spawn(async move {
            while let Some(mut size) = resize_rx.recv().await {
                while let Ok(newer) = resize_rx.try_recv() {
                    size = newer;
                }
                if pty_resizer.resize_async(size.0, size.1).await.is_err() {
                    break;
                }
            }
        });

        // Reader task: parses PTY stdout directly into `alacritty_terminal::Term`.
        let term = Arc::clone(&session.term);
        let parser = Arc::clone(&session.parser);
        let osc = Arc::clone(&session.osc);
        let event_proxy = session.event_proxy.clone();
        let metadata = Arc::clone(&session.metadata);
        let bytes_received = Arc::clone(&session.bytes_received);
        let exited = Arc::clone(&session.exited);
        let mut notify_tx = session.notify_tx.clone();
        let reply_tx = write_tx;
        let epoch = session.epoch;
        let last_write_nanos = Arc::clone(&session.last_write_nanos);

        handle.spawn(async move {
            let mut events = Vec::new();
            while let Some(chunk) = output.recv().await {
                let mut total_bytes = chunk.len() as u64;
                // Drain ready chunks while holding the lock briefly to boost bulk throughput.
                let replies = {
                    let mut term_guard = term.lock();
                    let mut parser_guard = parser.lock().unwrap_or_else(|e| e.into_inner());
                    let mut osc_guard = osc.lock().unwrap_or_else(|e| e.into_inner());
                    apply_chunk(
                        &mut term_guard,
                        &mut parser_guard,
                        &mut osc_guard,
                        &mut events,
                        &chunk,
                    );
                    let mut drained = 0usize;
                    while drained < 4 {
                        match output.recv_now() {
                            Some(more) => {
                                total_bytes += more.len() as u64;
                                apply_chunk(
                                    &mut term_guard,
                                    &mut parser_guard,
                                    &mut osc_guard,
                                    &mut events,
                                    &more,
                                );
                                drained += 1;
                            }
                            None => break,
                        }
                    }
                    event_proxy.take_replies()
                };
                bytes_received.fetch_add(total_bytes, Ordering::Relaxed);
                last_write_nanos.store(epoch.elapsed().as_nanos() as u64, Ordering::Relaxed);
                if !events.is_empty() {
                    if let Ok(mut meta) = metadata.lock() {
                        for ev in events.drain(..) {
                            match ev {
                                OscEvent::Title(t) => meta.title = Some(t),
                                OscEvent::Cwd(c) => meta.cwd = Some(c),
                                _ => {}
                            }
                        }
                    } else {
                        events.clear();
                    }
                }
                if !replies.is_empty() {
                    let _ = reply_tx.send(replies);
                }
                // Bounded channel coalesces wakeups when output arrives faster than frame rate.
                let _ = notify_tx.try_send(());
            }
            exited.store(true, Ordering::Release);
            let _ = notify_tx.try_send(());
        });

        Ok(session)
    }

    /// Takes the coalesced redraw notification receiver (once).
    pub fn take_notify_rx(&mut self) -> Option<futures_mpsc::Receiver<()>> {
        self.notify_rx.take()
    }

    /// Feeds raw ANSI bytes directly into the grid (used for seeded content and tests).
    pub fn feed_bytes(&self, data: &[u8]) {
        let mut events = Vec::new();
        {
            let mut term_guard = self.term.lock();
            let mut parser_guard = self.parser.lock().unwrap_or_else(|e| e.into_inner());
            let mut osc_guard = self.osc.lock().unwrap_or_else(|e| e.into_inner());
            apply_chunk(
                &mut term_guard,
                &mut parser_guard,
                &mut osc_guard,
                &mut events,
                data,
            );
        }
        self.bytes_received
            .fetch_add(data.len() as u64, Ordering::Relaxed);
        self.last_write_nanos
            .store(self.epoch.elapsed().as_nanos() as u64, Ordering::Relaxed);
        if !events.is_empty()
            && let Ok(mut meta) = self.metadata.lock()
        {
            for ev in events {
                match ev {
                    OscEvent::Title(t) => meta.title = Some(t),
                    OscEvent::Cwd(c) => meta.cwd = Some(c),
                    _ => {}
                }
            }
        }
        let mut tx = self.notify_tx.clone();
        let _ = tx.try_send(());
    }

    /// Non-blocking write of keyboard/paste bytes to the PTY.
    pub fn write_bytes(&self, bytes: Vec<u8>) {
        if bytes.is_empty() {
            return;
        }
        if let Some(tx) = &self.write_tx {
            let _ = tx.send(bytes);
        }
    }

    /// Resizes both the `alacritty_terminal::Term` grid and the underlying PTY.
    pub fn resize(&self, cols: usize, rows: usize) {
        resize_term_and_pty(&self.term, self.resize_tx.as_ref(), cols, rows);
    }

    #[must_use]
    pub fn resize_sender(&self) -> Option<tokio_mpsc::UnboundedSender<(u16, u16)>> {
        self.resize_tx.clone()
    }

    #[must_use]
    pub fn term(&self) -> Arc<FairMutex<Term<TermEventProxy>>> {
        Arc::clone(&self.term)
    }

    #[must_use]
    pub fn mode(&self) -> TermMode {
        *self.term.lock().mode()
    }

    #[must_use]
    pub fn grid_size(&self) -> GridSize {
        let term = self.term.lock();
        GridSize {
            cols: term.columns(),
            rows: term.screen_lines(),
        }
    }

    #[must_use]
    pub fn bytes_received(&self) -> u64 {
        self.bytes_received.load(Ordering::Relaxed)
    }

    #[must_use]
    pub fn is_exited(&self) -> bool {
        self.exited.load(Ordering::Acquire)
    }

    #[must_use]
    pub fn title(&self) -> Option<String> {
        self.metadata.lock().ok().and_then(|m| m.title.clone())
    }

    #[must_use]
    pub fn cwd(&self) -> Option<String> {
        self.metadata.lock().ok().and_then(|m| m.cwd.clone())
    }

    pub fn scroll_display(&self, scroll: Scroll) {
        self.term.lock().scroll_display(scroll);
    }

    pub fn scroll_to_bottom(&self) {
        self.term.lock().scroll_display(Scroll::Bottom);
    }

    pub fn start_selection(&self, kind: SelectionType, point: Point, side: Side) {
        let mut term = self.term.lock();
        term.selection = Some(Selection::new(kind, point, side));
    }

    pub fn update_selection(&self, point: Point, side: Side) {
        let mut term = self.term.lock();
        if let Some(selection) = term.selection.as_mut() {
            selection.update(point, side);
        }
    }

    pub fn clear_selection(&self) {
        self.term.lock().selection = None;
    }

    #[must_use]
    pub fn selection_text(&self) -> Option<String> {
        self.term.lock().selection_to_string()
    }

    pub fn select_all(&self) {
        let mut term = self.term.lock();
        let top = term.grid().topmost_line();
        let bottom = term.grid().bottommost_line();
        let last_col = Column(term.columns().saturating_sub(1));
        let mut selection = Selection::new(
            SelectionType::Simple,
            Point::new(top, Column(0)),
            Side::Left,
        );
        selection.update(Point::new(bottom, last_col), Side::Right);
        term.selection = Some(selection);
    }

    /// Returns screen text (used by tests and diagnostics).
    #[must_use]
    pub fn visible_text(&self) -> String {
        let term = self.term.lock();
        let cols = term.columns();
        let rows = term.screen_lines();
        let offset = term.grid().display_offset() as i32;
        let mut out = String::new();
        for row in 0..rows as i32 {
            let line = Line(row - offset);
            let mut line_str = String::new();
            for col in 0..cols {
                line_str.push(term.grid()[line][Column(col)].c);
            }
            out.push_str(line_str.trim_end());
            if row + 1 < rows as i32 {
                out.push('\n');
            }
        }
        out
    }

    /// Converts a viewport row/col into an alacritty grid `Point` accounting for scrollback.
    #[must_use]
    pub fn viewport_to_point(&self, row: usize, col: usize) -> Point {
        let term = self.term.lock();
        let offset = term.grid().display_offset() as i32;
        let clamped_row = row.min(term.screen_lines().saturating_sub(1)) as i32;
        let clamped_col = col.min(term.columns().saturating_sub(1));
        Point::new(Line(clamped_row - offset), Column(clamped_col))
    }

    #[must_use]
    pub fn has_pty(&self) -> bool {
        self.pty.is_some()
    }
}

impl Drop for TerminalSession {
    fn drop(&mut self) {
        if let Some(pty) = self.pty.take() {
            let _ = pty.kill();
        }
    }
}

trait PtyOutputExt {
    fn recv_now(&mut self) -> Option<Vec<u8>>;
}

impl PtyOutputExt for orca_pty::PtyOutput {
    fn recv_now(&mut self) -> Option<Vec<u8>> {
        // `orca_pty::PtyOutput` only exposes async `recv`; use a no-op waker poll.
        use std::future::Future;
        use std::task::{Context, Poll, Waker};
        let waker = Waker::noop();
        let mut cx = Context::from_waker(waker);
        let fut = self.recv();
        let mut pinned = std::pin::pin!(fut);
        match pinned.as_mut().poll(&mut cx) {
            Poll::Ready(val) => val,
            Poll::Pending => None,
        }
    }
}

fn apply_chunk(
    term: &mut Term<TermEventProxy>,
    parser: &mut Processor,
    osc: &mut OscScanner,
    events: &mut Vec<OscEvent>,
    chunk: &[u8],
) {
    osc.scan(chunk, events);
    parser.advance(term, chunk);
}

pub(crate) fn resize_term_and_pty(
    term: &Arc<FairMutex<Term<TermEventProxy>>>,
    resize_tx: Option<&tokio_mpsc::UnboundedSender<(u16, u16)>>,
    cols: usize,
    rows: usize,
) {
    let size = GridSize::clamped(cols, rows);
    {
        let mut guard = term.lock();
        if guard.columns() == size.cols && guard.screen_lines() == size.rows {
            return;
        }
        guard.resize(size);
    }
    if let Some(tx) = resize_tx {
        let _ = tx.send((size.cols as u16, size.rows as u16));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn selection_and_scrollback_work_on_headless_session() {
        let session = TerminalSession::headless(20, 4, 1_000);
        for i in 0..10 {
            session.feed_bytes(format!("line {i}\r\n").as_bytes());
        }
        let bottom = session.visible_text();
        assert!(bottom.contains("line 9"));

        session.scroll_display(Scroll::Delta(4));
        let scrolled = session.visible_text();
        assert!(scrolled.contains("line 3"));

        session.scroll_to_bottom();
        // Select "line" on bottom row index 2.
        let p_start = session.viewport_to_point(2, 0);
        let p_end = session.viewport_to_point(2, 3);
        session.start_selection(SelectionType::Simple, p_start, Side::Left);
        session.update_selection(p_end, Side::Right);
        assert_eq!(session.selection_text().as_deref(), Some("line"));

        // Semantic (double-click) selects whole word.
        let p_word = session.viewport_to_point(2, 1);
        session.start_selection(SelectionType::Semantic, p_word, Side::Left);
        assert_eq!(session.selection_text().as_deref(), Some("line"));

        // Lines (triple-click) selects whole line.
        session.start_selection(SelectionType::Lines, p_word, Side::Left);
        assert_eq!(session.selection_text().as_deref(), Some("line 9\n"));
    }

    #[test]
    fn osc_title_and_cwd_are_captured() {
        let session = TerminalSession::headless(40, 6, 1_000);
        session.feed_bytes(b"\x1b]2;demo-shell\x07\x1b]7;file://localhost/tmp/work\x07ready");
        assert_eq!(session.title().as_deref(), Some("demo-shell"));
        assert_eq!(session.cwd().as_deref(), Some("/tmp/work"));
    }
}
