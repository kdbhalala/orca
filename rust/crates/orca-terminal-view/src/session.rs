//! Live PTY + `alacritty_terminal::Term` session backing `TerminalView`.
//!
//! One shared single-threaded tokio runtime drives all PTY read/write/resize tasks so
//! opening multiple terminals avoids spawning redundant async runtime pools.

use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Instant, SystemTime, UNIX_EPOCH};

use alacritty_terminal::event::{Event, EventListener};
use alacritty_terminal::grid::{Dimensions, Scroll};
use alacritty_terminal::index::{Column, Line, Point, Side};
use alacritty_terminal::selection::{Selection, SelectionType};
use alacritty_terminal::sync::FairMutex;
use alacritty_terminal::term::{Config, Term, TermMode};
use alacritty_terminal::vte::ansi::{CursorShape, CursorStyle, Processor};
use futures::channel::mpsc as futures_mpsc;
use orca_agents::status::{TerminalStatusMachine, TerminalStatusSnapshot, TerminalStatusUpdate};
use orca_pty::{PtyEnvOptions, PtyError, PtyOptions, PtySession, ShellRequest};
use orca_terminal::{OscEvent, OscScanner};
use thiserror::Error;
use tokio::sync::mpsc as tokio_mpsc;

use crate::images::{
    ImageCacheStats, ImageCommand, ImageDeleteTarget, ImageLimits, ImagePlacement,
    ImageTextureCache, InlineImageScanner,
};

#[path = "desktop.rs"]
mod desktop;
#[path = "hooks.rs"]
mod hooks;
#[path = "spawn.rs"]
mod spawn;
use desktop::{Desktop, Resize};
pub use hooks::in_workspace;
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

/// Callback invoked on the PTY reader thread (or caller thread of `feed_bytes`)
/// whenever a terminal's agent status changes or clears. Must be non-blocking.
pub type StatusSink = Arc<dyn Fn(TerminalStatusUpdate) + Send + Sync>;

#[derive(Default)]
struct StatusCell {
    machine: TerminalStatusMachine,
    sink: Option<StatusSink>,
    restored: Option<TerminalStatusUpdate>,
}

fn now_unix_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0)
}

fn apply_osc_events(
    events: &mut Vec<OscEvent>,
    metadata: &Mutex<TerminalMetadata>,
    status: &Mutex<StatusCell>,
) {
    if events.is_empty() {
        return;
    }
    let has_status_event = events.iter().any(|ev| {
        matches!(
            ev,
            OscEvent::Title(_)
                | OscEvent::AgentStatus(_)
                | OscEvent::ProgramStatus(_)
                | OscEvent::PromptStart
                | OscEvent::FullReset
        )
    });
    if let Ok(mut meta) = metadata.lock() {
        for ev in events.iter() {
            match ev {
                OscEvent::Title(t) => meta.title = Some(t.clone()),
                OscEvent::Cwd(c) => meta.cwd = Some(c.clone()),
                _ => {}
            }
        }
    }
    if has_status_event {
        let now = now_unix_ms();
        let mut to_emit = Vec::new();
        let sink = if let Ok(mut cell) = status.lock() {
            for ev in events.iter() {
                if matches!(
                    ev,
                    OscEvent::Title(_)
                        | OscEvent::AgentStatus(_)
                        | OscEvent::ProgramStatus(_)
                        | OscEvent::PromptStart
                        | OscEvent::FullReset
                ) {
                    let upd = cell.machine.handle_osc_event(ev, now);
                    if !upd.is_noop() {
                        to_emit.push(upd);
                    }
                }
            }
            if to_emit.is_empty() {
                None
            } else {
                cell.sink.clone()
            }
        } else {
            None
        };
        if let Some(sink) = sink {
            for upd in to_emit {
                sink(upd);
            }
        }
    }
    events.clear();
}

/// Shared inline image texture cache and active placements anchored to grid coordinates.
pub(crate) struct ImageState {
    pub(crate) cache: ImageTextureCache,
    pub(crate) placements: Vec<ImagePlacement>,
    pub(crate) limits: ImageLimits,
    pub(crate) last_idle_sweep: Instant,
}

impl Default for ImageState {
    fn default() -> Self {
        Self {
            cache: ImageTextureCache::default(),
            placements: Vec::new(),
            limits: ImageLimits::default(),
            last_idle_sweep: Instant::now(),
        }
    }
}

impl ImageState {
    fn apply_commands(&mut self, commands: Vec<ImageCommand>, anchor: Point) {
        for cmd in commands {
            match cmd {
                ImageCommand::Show {
                    id,
                    image,
                    display,
                    size_hint,
                } => {
                    let protocol = image.protocol;
                    let pixel_width = image.width;
                    let pixel_height = image.height;
                    if let Some(assigned_id) = self.cache.insert(id, image)
                        && display
                    {
                        if self.placements.len() >= self.limits.max_placements {
                            self.placements.remove(0);
                        }
                        self.placements.push(ImagePlacement {
                            image_id: assigned_id,
                            protocol,
                            anchor,
                            pixel_width,
                            pixel_height,
                            cols: size_hint.cols,
                            rows: size_hint.rows,
                            preserve_aspect: size_hint.preserve_aspect,
                        });
                    }
                }
                ImageCommand::Delete(ImageDeleteTarget::All) => {
                    self.placements.clear();
                    self.cache.clear();
                }
                ImageCommand::Delete(ImageDeleteTarget::ById(id)) => {
                    self.placements.retain(|p| p.image_id != id);
                    self.cache.remove(id);
                }
            }
        }
    }
}

/// Shared terminal state and optional live PTY transport.
pub struct TerminalSession {
    term: Arc<FairMutex<Term<TermEventProxy>>>,
    parser: Arc<Mutex<Processor>>,
    osc: Arc<Mutex<OscScanner>>,
    image_scanner: Arc<Mutex<InlineImageScanner>>,
    image_state: Arc<Mutex<ImageState>>,
    event_proxy: TermEventProxy,
    metadata: Arc<Mutex<TerminalMetadata>>,
    status: Arc<Mutex<StatusCell>>,
    hooks: Option<hooks::PaneHooks>,
    write_tx: Option<tokio_mpsc::UnboundedSender<Vec<u8>>>,
    desktop: Option<Desktop>,
    pub initial_cwd: Option<std::path::PathBuf>,
    resize_tx: Option<Resize>,
    pty: Option<Arc<PtySession>>,
    bytes_received: Arc<AtomicU64>,
    exited: Arc<AtomicBool>,
    notify_pending: Arc<AtomicBool>,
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
            image_scanner: Arc::new(Mutex::new(InlineImageScanner::default())),
            image_state: Arc::new(Mutex::new(ImageState::default())),
            event_proxy,
            metadata: Arc::new(Mutex::new(TerminalMetadata::default())),
            status: Arc::new(Mutex::new(StatusCell::default())),
            hooks: None,
            write_tx: None,
            desktop: None,
            initial_cwd: None,
            resize_tx: None,
            pty: None,
            bytes_received: Arc::new(AtomicU64::new(0)),
            exited: Arc::new(AtomicBool::new(false)),
            notify_pending: Arc::new(AtomicBool::new(false)),
            notify_rx: Some(notify_rx),
            notify_tx,
        }
    }

    /// Takes the coalesced redraw notification receiver and pending flag (once).
    pub fn take_notify_rx(&mut self) -> Option<(futures_mpsc::Receiver<()>, Arc<AtomicBool>)> {
        self.notify_rx
            .take()
            .map(|rx| (rx, Arc::clone(&self.notify_pending)))
    }

    /// Feeds raw ANSI bytes directly into the grid (used for seeded content and tests).
    pub fn feed_bytes(&self, data: &[u8]) {
        let mut events = Vec::new();
        let mut img_cmds = Vec::new();
        {
            let mut osc_guard = self.osc.lock().unwrap_or_else(|e| e.into_inner());
            osc_guard.scan(data, &mut events);
        }
        {
            let mut img_guard = self.image_scanner.lock().unwrap_or_else(|e| e.into_inner());
            img_guard.scan(data, &mut img_cmds);
        }
        let cursor_pt = {
            let mut term_guard = self.term.lock();
            let mut parser_guard = self.parser.lock().unwrap_or_else(|e| e.into_inner());
            parser_guard.advance(&mut *term_guard, data);
            if !img_cmds.is_empty() {
                Some(term_guard.grid().cursor.point)
            } else {
                None
            }
        };
        self.bytes_received
            .fetch_add(data.len() as u64, Ordering::Relaxed);
        if !events.is_empty() {
            apply_osc_events(&mut events, &self.metadata, &self.status);
        }
        if !img_cmds.is_empty()
            && let Ok(mut imgs) = self.image_state.lock()
        {
            let anchor = cursor_pt.unwrap_or_else(|| Point::new(Line(0), Column(0)));
            imgs.apply_commands(img_cmds, anchor);
        }
        let mut tx = self.notify_tx.clone();
        let _ = tx.try_send(());
    }

    #[must_use]
    pub fn image_cache_stats(&self) -> ImageCacheStats {
        self.image_state
            .lock()
            .map(|s| s.cache.stats())
            .unwrap_or_default()
    }

    #[must_use]
    pub fn image_placements(&self) -> Vec<ImagePlacement> {
        self.image_state
            .lock()
            .map(|s| s.placements.clone())
            .unwrap_or_default()
    }

    pub fn evict_idle_images(&self, now: Instant) -> usize {
        self.image_state
            .lock()
            .map(|mut s| s.cache.evict_idle(now))
            .unwrap_or(0)
    }

    #[must_use]
    pub(crate) fn image_state(&self) -> Arc<Mutex<ImageState>> {
        Arc::clone(&self.image_state)
    }

    /// Non-blocking write of keyboard/paste bytes to the PTY.
    pub fn attach_transport(
        &mut self,
        input: tokio_mpsc::UnboundedSender<Vec<u8>>,
        size: tokio_mpsc::UnboundedSender<(u16, u16)>,
    ) {
        self.write_tx = Some(input);
        self.resize_tx = Some(Resize::Local(size));
    }

    pub fn write_bytes(&self, bytes: Vec<u8>) {
        if bytes.is_empty() {
            return;
        }
        if let Some(d) = &self.desktop {
            if !self.is_exited() && !d.input(bytes) {
                self.feed_bytes(
                    b"\r\nTerminal busy. Input was not sent. Retry when output resumes.\r\n",
                );
            }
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
    pub(crate) fn resize_sender(&self) -> Option<Resize> {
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

    /// Applies the default cursor and history length; a program's own cursor choice still wins.
    pub fn configure(&self, cursor: CursorShape, scrollback: usize) {
        self.term.lock().set_options(Config {
            scrolling_history: scrollback.clamp(1_000, 50_000),
            kitty_keyboard: false,
            default_cursor_style: CursorStyle {
                shape: cursor,
                blinking: false,
            },
            ..Config::default()
        });
    }

    /// Registers a non-blocking callback for agent-status changes and exits.
    /// Does not require the terminal view to be visible.
    pub fn set_status_sink(&self, sink: StatusSink) {
        if let Ok(mut cell) = self.status.lock() {
            cell.sink = Some(sink.clone());
            if let Some(update) = cell.restored.take() {
                sink(update);
            }
        }
    }

    #[must_use]
    pub fn status_snapshot(&self) -> TerminalStatusSnapshot {
        self.status
            .lock()
            .map(|c| c.machine.snapshot())
            .unwrap_or_default()
    }

    /// The pane is closing: drop its status and unread mark, and ignore later output.
    pub fn clear_status(&self) {
        let (upd, sink) = if let Ok(mut cell) = self.status.lock() {
            let mut upd = cell.machine.clear();
            upd.cleared = true;
            upd.pane_closed = true;
            (Some(upd), cell.sink.take())
        } else {
            (None, None)
        };
        if let (Some(upd), Some(sink)) = (upd, sink) {
            sink(upd);
        }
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
        self.desktop.is_some() || self.pty.is_some() || self.write_tx.is_some()
    }

    #[must_use]
    pub fn pid(&self) -> Option<u32> {
        self.desktop
            .as_ref()
            .and_then(Desktop::pid)
            .or_else(|| self.pty.as_ref().and_then(|p| p.pid()))
    }

    #[must_use]
    pub fn pty_arc(&self) -> Option<Arc<PtySession>> {
        self.pty.clone()
    }

    /// Claims retirement synchronously on the caller's thread so `Drop` neither races nor blocks,
    /// then runs the `ps` snapshot, job sweep, and SIGHUP grace wait on a background thread.
    pub fn terminate_async(&self, is_agent: bool) {
        if let Some(d) = &self.desktop {
            d.retire(is_agent);
            return;
        }
        let Some(pty) = self.pty.clone() else {
            return;
        };
        if !pty.try_claim_retire() {
            return;
        }
        let spawned = std::thread::Builder::new()
            .name("orca-pty-retire".into())
            .spawn({
                let pty = Arc::clone(&pty);
                move || {
                    if let Some(plan) = pty.run_claimed_retire(!is_agent) {
                        let deadline = std::time::Instant::now()
                            + orca_os::process::pty_retire::ROOT_SHELL_HANGUP_GRACE;
                        if !plan.wait_until(deadline) {
                            plan.escalate_if_alive();
                        }
                    }
                }
            });
        if spawned.is_err() {
            pty.release_retire_claim();
        }
    }

    /// Starts retirement immediately and returns the plan so app quit can share ONE deadline.
    #[must_use]
    pub fn start_retire(&self, is_agent: bool) -> Option<orca_pty::TerminatePlan> {
        self.pty.as_ref()?.start_retire(!is_agent)
    }

    /// Graceful bounded termination (idempotent; no-op once exited or already retiring).
    pub fn terminate(&self) {
        if let Some(pty) = &self.pty {
            let deadline =
                std::time::Instant::now() + orca_os::process::pty_retire::ROOT_SHELL_HANGUP_GRACE;
            pty.terminate_graceful(true, deadline);
        }
    }
}

impl Drop for TerminalSession {
    fn drop(&mut self) {
        // Guarded by Lifecycle/reap_guard: no-op if already exited or already retiring.
        if let Some(pty) = self.pty.take() {
            let _ = pty.kill();
        }
    }
}

pub(crate) fn resize_term_and_pty(
    term: &Arc<FairMutex<Term<TermEventProxy>>>,
    resize_tx: Option<&Resize>,
    cols: usize,
    rows: usize,
) {
    let size = GridSize::clamped(cols, rows);
    if let Some(tx @ Resize::Remote(_)) = resize_tx {
        tx.send((size.cols as u16, size.rows as u16));
        return;
    }
    {
        let mut guard = term.lock();
        if guard.columns() == size.cols && guard.screen_lines() == size.rows {
            return;
        }
        guard.resize(size);
    }
    if let Some(tx) = resize_tx {
        tx.send((size.cols as u16, size.rows as u16));
    }
}

#[cfg(test)]
#[path = "session_tests.rs"]
mod tests;
