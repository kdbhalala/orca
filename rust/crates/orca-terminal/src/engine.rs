use std::sync::{Arc, Mutex};

use alacritty_terminal::event::{Event, EventListener};
use alacritty_terminal::grid::Dimensions;
use alacritty_terminal::term::{Config, Term, TermMode};
use alacritty_terminal::vte::ansi::Processor;

use crate::osc::{OscEvent, OscScanner};
use crate::snapshot::{TerminalModes, TerminalSnapshot, serialize_grid};

/// Desktop default (`DESKTOP_TERMINAL_SCROLLBACK_ROWS_DEFAULT`) and clamp range.
pub const SCROLLBACK_DEFAULT: usize = 5_000;
const SCROLLBACK_MIN: usize = 1_000;
const SCROLLBACK_MAX: usize = 50_000;
const TAIL_LIMIT: usize = 4096;
#[derive(Debug, Clone, Copy)]
pub struct EngineConfig {
    pub cols: usize,
    pub rows: usize,
    pub scrollback: usize,
}

impl Default for EngineConfig {
    fn default() -> Self {
        Self {
            cols: 80,
            rows: 24,
            scrollback: SCROLLBACK_DEFAULT,
        }
    }
}

/// Result of feeding PTY output.
#[derive(Debug, Default)]
pub struct WriteOutcome {
    /// OSC events in byte order.
    pub events: Vec<OscEvent>,
    /// Bytes the terminal answers back to the PTY (DA, DSR, ...).
    pub replies: Vec<u8>,
}

#[derive(Clone, Default)]
struct Listener(Arc<Mutex<Vec<u8>>>);

impl EventListener for Listener {
    fn send_event(&self, event: Event) {
        if let Event::PtyWrite(s) = event
            && let Ok(mut b) = self.0.lock()
        {
            b.extend_from_slice(s.as_bytes());
        }
    }
}

struct Size(usize, usize);
impl Dimensions for Size {
    fn total_lines(&self) -> usize {
        self.1
    }
    fn screen_lines(&self) -> usize {
        self.1
    }
    fn columns(&self) -> usize {
        self.0
    }
}

pub struct Engine {
    history_limit: usize,
    history_bytes: usize,
    term: Term<Listener>,
    parser: Processor,
    osc: OscScanner,
    replies: Listener,
    cwd: Option<String>,
    title: Option<String>,
    /// Escape sequence cut by the end of the last chunk.
    tail: Vec<u8>,
    /// Primary buffer serialised when the alternate screen was entered.
    normal_ansi: Option<(String, usize)>,
}

impl Engine {
    pub fn new(cfg: EngineConfig) -> Self {
        Self::with_history_budget(cfg, 128 * 1024 * 1024)
    }

    fn options(cols: usize, limit: usize, bytes: usize) -> Config {
        let row_bytes =
            cols.clamp(2, 1024) * std::mem::size_of::<alacritty_terminal::term::cell::Cell>();
        Config {
            kitty_keyboard: true,
            scrolling_history: limit.min(bytes / row_bytes),
            ..Config::default()
        }
    }

    /// Budget covers history cell storage, excluding links and combining characters.
    pub fn with_history_budget(cfg: EngineConfig, history_bytes: usize) -> Self {
        let replies = Listener::default();
        let history_limit = cfg.scrollback.clamp(SCROLLBACK_MIN, SCROLLBACK_MAX);
        let config = Self::options(cfg.cols, history_limit, history_bytes);
        let term = Term::new(
            config,
            &Size(cfg.cols.clamp(2, 1024), cfg.rows.clamp(1, 1024)),
            replies.clone(),
        );
        Self {
            history_limit,
            history_bytes,
            term,
            parser: Processor::new(),
            osc: OscScanner::new(),
            replies,
            cwd: None,
            title: None,
            tail: Vec::new(),
            normal_ansi: None,
        }
    }

    /// Replay order follows src/main/daemon/emulation/headless-emulator-snapshot.ts.
    pub fn restore(snapshot: &TerminalSnapshot, scrollback: usize) -> Self {
        let mut engine = Self::new(EngineConfig {
            cols: snapshot.cols,
            rows: snapshot.rows,
            scrollback,
        });
        for part in [
            &snapshot.scrollback_ansi,
            &snapshot.rehydrate_sequences,
            &snapshot.snapshot_ansi,
        ] {
            engine.write(part.as_bytes());
        }
        if let Some(flags) = snapshot.modes.kitty_keyboard_flags {
            engine.write(format!("\x1b[={flags}u").as_bytes());
        }
        if let Some(tail) = &snapshot.pending_escape_tail_ansi {
            engine.write(tail.as_bytes());
        }
        engine.title.clone_from(&snapshot.last_title);
        engine.cwd.clone_from(&snapshot.cwd);
        engine
    }

    /// The session schedules this deadline only while DECSET 2026 is active.
    pub fn sync_deadline(&self) -> Option<std::time::Instant> {
        self.parser.sync_timeout().sync_timeout()
    }

    pub fn flush_sync(&mut self) {
        if self.sync_deadline().is_some() {
            self.parser.stop_sync(&mut self.term);
        }
    }

    pub fn write(&mut self, data: &[u8]) -> WriteOutcome {
        if self
            .sync_deadline()
            .is_some_and(|deadline| deadline <= std::time::Instant::now())
        {
            self.flush_sync();
        }
        let mut out = WriteOutcome::default();
        self.osc.scan(data, &mut out.events);
        for ev in &out.events {
            match ev {
                OscEvent::Title(t) => self.title = Some(t.clone()),
                OscEvent::Cwd(c) => self.cwd = Some(c.clone()),
                _ => {}
            }
        }
        self.feed(data);
        self.update_tail(data);
        if let Ok(mut r) = self.replies.0.lock() {
            out.replies = std::mem::take(&mut *r);
        }
        out
    }

    /// Feed the parser, snapshotting the primary buffer just before an alternate-screen entry
    /// (alacritty keeps the inactive grid private).
    fn feed(&mut self, data: &[u8]) {
        let mut start = 0;
        for end in memchr::memchr_iter(b'h', data) {
            let prefix = &data[..end];
            let joined;
            let seq = if let Some(at) = prefix.iter().rev().take(64).position(|&b| b == 27) {
                &prefix[end - at - 1..]
            } else if end < 64 && !self.tail.is_empty() {
                joined = [self.tail.as_slice(), prefix].concat();
                &joined
            } else {
                continue;
            };
            let Some(params) = seq.strip_prefix(b"\x1b[?") else {
                continue;
            };
            if params
                .split(|&c| c == b';')
                .any(|p| matches!(p, b"1049" | b"1047" | b"47"))
            {
                self.parser.advance(&mut self.term, &data[start..end]);
                if !self.term.mode().contains(TermMode::ALT_SCREEN) {
                    let grid = self.term.grid();
                    self.normal_ansi =
                        Some((serialize_grid(grid, usize::MAX, true), grid.history_size()));
                }
                self.parser.advance(&mut self.term, b"h");
                start = end + 1;
            }
        }
        self.parser.advance(&mut self.term, &data[start..]);
        if !self.term.mode().contains(TermMode::ALT_SCREEN) {
            self.normal_ansi = None;
        }
    }

    pub fn resize(&mut self, cols: usize, rows: usize) {
        self.term
            .set_options(Self::options(cols, self.history_limit, self.history_bytes));
        self.term
            .resize(Size(cols.clamp(2, 1024), rows.clamp(1, 1024)));
    }

    pub fn cwd(&self) -> Option<&str> {
        self.cwd.as_deref()
    }

    pub fn title(&self) -> Option<&str> {
        self.title.as_deref()
    }

    pub fn cols(&self) -> usize {
        self.term.columns()
    }

    pub fn rows(&self) -> usize {
        self.term.screen_lines()
    }

    /// `scrollback_rows`: cap on history rows serialised (TS `scrollbackRows`); `None` = all.
    pub fn snapshot(&self, scrollback_rows: Option<usize>) -> TerminalSnapshot {
        let modes = TerminalModes::from_mode(self.term.mode());
        let limit = scrollback_rows.unwrap_or(usize::MAX);
        let grid = self.term.grid();
        let in_alt = modes.alternate_screen;
        // In alt mode the grid is the alternate frame; history lives in the cached primary buffer.
        let (snapshot_ansi, scrollback_ansi, scrollback_lines) = if in_alt {
            (
                serialize_grid(grid, 0, true),
                self.normal_ansi
                    .as_ref()
                    .map(|v| v.0.clone())
                    .unwrap_or_default(),
                self.normal_ansi.as_ref().map_or(0, |v| v.1),
            )
        } else {
            (
                serialize_grid(grid, limit, true),
                String::new(),
                grid.history_size(),
            )
        };
        TerminalSnapshot {
            snapshot_ansi,
            pending_escape_tail_ansi: (!self.tail.is_empty())
                .then(|| String::from_utf8_lossy(&self.tail).into_owned()),
            scrollback_ansi,
            rehydrate_sequences: modes.rehydrate_sequences(),
            cwd: self.cwd.clone(),
            modes,
            cols: self.term.columns(),
            rows: self.term.screen_lines(),
            scrollback_lines,
            last_title: self.title.clone(),
        }
    }

    fn update_tail(&mut self, data: &[u8]) {
        let joined;
        let src: &[u8] = if self.tail.is_empty() {
            data
        } else {
            joined = [self.tail.as_slice(), data].concat();
            &joined
        };
        let new = incomplete_tail(src).to_vec();
        self.tail = if new.len() > TAIL_LIMIT {
            Vec::new()
        } else {
            new
        };
    }
}

/// Trailing bytes of an escape sequence that has started but not finished.
fn incomplete_tail(data: &[u8]) -> &[u8] {
    let Some(esc) = memchr::memrchr(0x1b, data) else {
        return &[];
    };
    let seq = &data[esc..];
    let complete = match seq.get(1) {
        None => false,
        Some(b'[') => seq[2..].iter().any(|b| (0x40..=0x7e).contains(b)),
        Some(b']') | Some(b'P') | Some(b'_') | Some(b'^') | Some(b'X') => {
            seq.contains(&0x07) || seq.windows(2).any(|w| w == b"\x1b\\")
        }
        Some(0x20..=0x2f) => seq[1..].iter().any(|b| (0x30..=0x7e).contains(b)),
        Some(_) => true,
    };
    if complete { &[] } else { seq }
}

/// An idle engine cannot access the grid until resume restores the packed rows.
pub struct IdleEngine {
    engine: Engine,
    text: String,
    styles: Vec<(usize, alacritty_terminal::term::cell::Cell)>,
}

impl Engine {
    /// Preserve the live parser, cursor, and modes while packing repeated cell attributes.
    pub fn park(mut self) -> IdleEngine {
        use alacritty_terminal::index::Line;
        let grid = self.term.grid_mut();
        let history = grid.history_size();
        let mut text = String::with_capacity(history * grid.columns());
        let mut styles = Vec::new();
        let mut last = alacritty_terminal::term::cell::Cell::default();
        for line in -(history as i32)..0 {
            let row = std::mem::take(&mut grid[Line(line)]);
            for cell in &row[..] {
                let mut style = cell.clone();
                style.c = ' ';
                if style != last {
                    styles.push((text.len(), style.clone()));
                    last = style;
                }
                text.push(cell.c);
            }
        }
        IdleEngine {
            engine: self,
            text,
            styles,
        }
    }
}

impl IdleEngine {
    pub fn resume(mut self) -> Engine {
        use alacritty_terminal::{grid::Row, index::Line, term::cell::Cell};
        let grid = self.engine.term.grid_mut();
        let mut chars = self.text.char_indices();
        let mut styles = self.styles.into_iter().peekable();
        let mut style = Cell::default();
        let cols = grid.columns();
        for line in -(grid.history_size() as i32)..0 {
            let cells = chars
                .by_ref()
                .take(cols)
                .map(|(offset, c)| {
                    if let Some((_, next)) = styles.next_if(|(at, _)| *at == offset) {
                        style = next;
                    }
                    Cell { c, ..style.clone() }
                })
                .collect();
            grid[Line(line)] = Row::from_vec(cells, cols);
        }
        self.engine
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use alacritty_terminal::index::{Column, Line};

    fn eng() -> Engine {
        Engine::new(EngineConfig {
            cols: 20,
            rows: 4,
            scrollback: 1000,
        })
    }

    /// Replaying snapshotAnsi into a fresh engine must reproduce the same snapshot.
    #[test]
    fn snapshot_round_trips_with_scrollback_color_and_cursor() {
        let mut a = eng();
        for i in 0..10 {
            a.write(format!("\x1b[3{}mline {i}\x1b[0m\r\n", i % 7).as_bytes());
        }
        a.write(b"\x1b[1;4mbold\x1b[0m \x1b]7;file:///tmp/x%20y\x07\x1b]2;hello\x07");
        let s1 = a.snapshot(None);
        assert_eq!(a.park().resume().snapshot(None), s1);
        assert_eq!(s1.scrollback_lines, 7);
        assert_eq!(s1.cwd.as_deref(), Some("/tmp/x y"));
        assert_eq!(s1.last_title.as_deref(), Some("hello"));
        let json = serde_json::to_vec(&s1).expect("encode");
        let b = Engine::restore(&serde_json::from_slice(&json).expect("decode"), 1000);
        let s2 = b.snapshot(None);
        assert_eq!(s1, s2);
        assert!(s1.snapshot_ansi.contains("line 0") && s1.snapshot_ansi.ends_with("H"));
    }

    /// Every cell with its wrap flag, and both cursors with their pending-wrap state.
    fn screen(e: &Engine) -> impl PartialEq + std::fmt::Debug {
        let grid = e.term.grid();
        let cells: Vec<_> = (-(grid.history_size() as i32)..grid.screen_lines() as i32)
            .flat_map(|line| (0..grid.columns()).map(move |x| grid[Line(line)][Column(x)].clone()))
            .collect();
        let cursor = [&grid.cursor, &grid.saved_cursor].map(|c| (c.point, c.input_needs_wrap));
        (cells, cursor)
    }

    #[test]
    fn snapshot_round_trips_wrapped_edges() {
        let full = "x".repeat(20);
        for input in [
            full.clone(),
            format!("{full} "),
            format!("{full}     \r\nnext"),
            format!("{full}yyyyy\x1b[2K"),
            format!("{}漢字", "a".repeat(19)),
            format!("{}漢", "a".repeat(18)),
            format!("{full}\x1b7\r\nnext"),
            format!("1\r\n2\r\n3\r\n{full} \r\n4\r\n5\r\n6\r\n7"),
        ] {
            let mut a = eng();
            a.write(input.as_bytes());
            let b = Engine::restore(&a.snapshot(None), 1000);
            assert_eq!(screen(&a), screen(&b), "{input:?}");
        }
    }

    #[test]
    fn alt_screen_splits_primary_and_modes() {
        let mut a = eng();
        a.write(b"primary\r\n\x1b[?2004h\x1b[?104");
        a.write(b"9h\x1b[?1000h\x1b[?1006h\x1b[Halt!");
        let s = a.snapshot(None);
        assert!(s.modes.alternate_screen && s.modes.bracketed_paste);
        assert_eq!(s.modes.mouse_tracking_mode.as_deref(), Some("vt200"));
        assert!(s.snapshot_ansi.contains("alt!") && !s.snapshot_ansi.contains("primary"));
        assert!(s.scrollback_ansi.contains("primary"));
        assert!(s.rehydrate_sequences.starts_with("\x1b[0m\x1b[?1049h"));
        a.write(b"\x1b[?1049l");
        assert!(a.snapshot(None).scrollback_ansi.is_empty());
    }

    #[test]
    fn partial_escape_tail_is_reported_and_cleared() {
        let mut a = eng();
        a.write(b"ab\x1b[3");
        assert_eq!(
            a.snapshot(None).pending_escape_tail_ansi.as_deref(),
            Some("\x1b[3")
        );
        a.write(b"1mred");
        assert!(a.snapshot(None).pending_escape_tail_ansi.is_none());
    }

    #[test]
    fn device_attribute_query_gets_a_reply() {
        let mut a = eng();
        assert!(!a.write(b"\x1b[c").replies.is_empty());
    }

    #[test]
    fn snapshot_json_uses_ts_field_names() {
        let v = serde_json::to_value(eng().snapshot(None)).expect("json");
        for k in [
            "snapshotAnsi",
            "scrollbackAnsi",
            "rehydrateSequences",
            "scrollbackLines",
            "modes",
        ] {
            assert!(v.get(k).is_some(), "{k}");
        }
        assert!(v["modes"].get("bracketedPaste").is_some());
    }
}
