//! GPU-accelerated GPUI terminal pane backed by `alacritty_terminal` and `orca-pty`.

pub mod colors;
pub mod element;
pub mod floating;
pub mod images;
pub mod keys;
mod layout;
pub mod links;
pub mod paste;
mod prefs;
pub mod search;
mod search_bar;
pub mod session;
pub mod split;
pub mod split_layout;
pub mod view;

pub use alacritty_terminal::vte::ansi::CursorShape;
pub use colors::TerminalPalette;
pub use element::{TerminalBounds, TerminalElement, TerminalElementStyle};
pub use floating::{FloatingDragKind, FloatingRect, FloatingTerminalState};
pub use images::{
    DEFAULT_MAX_CACHE_BYTES, DEFAULT_MAX_IDLE, DecodedImage, ImageCacheStats, ImageCommand,
    ImageDeleteTarget, ImageError, ImageLimits, ImagePlacement, ImageProtocol, ImageTextureCache,
    InlineImageScanner,
};
pub use keys::{
    TerminalShortcut, action_id_to_terminal_shortcut, encode_paste, keystroke_to_bytes,
    match_shortcut, resolve_terminal_shortcut,
};
pub use links::{
    HoveredLink, LinkSpan, detect_link_at, is_open_link_modifier, is_open_link_modifier_for,
    is_safe_url,
};
pub use orca_os::process::pty_retire::ROOT_SHELL_HANGUP_GRACE;
pub use orca_os::process::{effective_path, login_shell_path};
pub use orca_pty::retire_many;
pub use paste::{PasteContent, paste_content};
pub use prefs::{TerminalPrefs, scrollback, set_scrollback};
pub use search::{
    MAX_SEARCH_MATCHES, MatchHighlight, SearchHighlights, SearchMatch, SearchState, find_matches,
    scroll_to_match,
};
pub use session::{in_workspace, 
    DEFAULT_SCROLLBACK, GridSize, StatusSink, TermEventProxy, TerminalMetadata, TerminalSession,
    TerminalSessionError,
};
pub use split::{FocusDirection, PaneId, SplitAxis, SplitLayout, SplitNode, SplitTerminalView};
pub use view::{RemoteHost, TerminalView, Uploaded};
