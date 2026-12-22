//! GPU-accelerated GPUI terminal pane backed by `alacritty_terminal` and `orca-pty`.

pub mod colors;
pub mod element;
pub mod keys;
pub mod links;
pub mod search;
mod search_bar;
pub mod session;
pub mod view;

pub use colors::TerminalPalette;
pub use element::{TerminalBounds, TerminalElement, TerminalElementStyle};
pub use keys::{TerminalShortcut, encode_paste, keystroke_to_bytes, match_shortcut};
pub use links::{
    HoveredLink, LinkSpan, detect_link_at, is_open_link_modifier, is_open_link_modifier_for,
    is_safe_url,
};
pub use search::{
    MAX_SEARCH_MATCHES, MatchHighlight, SearchHighlights, SearchMatch, SearchState, find_matches,
    scroll_to_match,
};
pub use session::{
    DEFAULT_SCROLLBACK, GridSize, TermEventProxy, TerminalMetadata, TerminalSession,
    TerminalSessionError,
};
pub use view::TerminalView;
