//! Terminal settings the app applies to every pane, live and at spawn.

use std::sync::atomic::{AtomicUsize, Ordering};

use alacritty_terminal::vte::ansi::CursorShape;
use gpui::{App, Global};

use crate::session::DEFAULT_SCROLLBACK;

static SCROLLBACK: AtomicUsize = AtomicUsize::new(DEFAULT_SCROLLBACK);

/// History rows for a new shell; the daemon is told this before any view exists.
#[must_use]
pub fn scrollback() -> usize {
    SCROLLBACK.load(Ordering::Relaxed)
}

pub fn set_scrollback(rows: usize) {
    SCROLLBACK.store(rows, Ordering::Relaxed);
}

#[derive(Clone, Debug, PartialEq)]
pub struct TerminalPrefs {
    /// `None` draws the platform's monospace face.
    pub font_family: Option<String>,
    pub font_size: f32,
    /// Multiple of the font's natural line, as xterm's `lineHeight`.
    pub line_height: f32,
    pub cursor: CursorShape,
    pub copy_on_select: bool,
}

impl Global for TerminalPrefs {}

impl TerminalPrefs {
    #[must_use]
    pub fn get(cx: &App) -> Option<Self> {
        cx.try_global::<Self>().cloned()
    }
}
