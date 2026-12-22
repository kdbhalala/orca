//! Headless VT state per PTY (replaces `src/main/daemon/emulation`, xterm headless).

mod engine;
mod osc;
mod snapshot;

pub use engine::{Engine, EngineConfig, IdleEngine, WriteOutcome};
pub use osc::{OscEvent, OscScanner, is_plain_local_path};
pub use snapshot::{TerminalModes, TerminalSnapshot};
