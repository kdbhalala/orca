//! GPU-accelerated GPUI terminal pane backed by `alacritty_terminal` and `orca-pty`.

pub mod colors;
pub mod element;
pub mod keys;
pub mod session;
pub mod view;

pub use colors::TerminalPalette;
pub use element::{TerminalBounds, TerminalElement, TerminalElementStyle};
pub use keys::{TerminalShortcut, encode_paste, keystroke_to_bytes, match_shortcut};
pub use session::{
    DEFAULT_SCROLLBACK, GridSize, TermEventProxy, TerminalMetadata, TerminalSession,
    TerminalSessionError,
};
pub use view::TerminalView;
