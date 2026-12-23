//! Setup and archive scripts around workspace create and remove.

pub mod create;
pub mod flow;
pub mod project;
pub mod prompt;
pub mod remove;
mod tabs;

/// What the shell holds while a script question or run is open.
#[derive(Default)]
pub struct State {
    pub prompt: Option<prompt::Prompt>,
    /// Stops the running archive script.
    pub(crate) archive_cancel: Option<tokio::sync::oneshot::Sender<()>>,
    /// The archive script failed, so removal asks again. Holds the removal's `force`.
    pub(crate) archive_failed: Option<bool>,
    #[cfg(feature = "gate")]
    pub(crate) launch_hold: Option<tokio::sync::oneshot::Receiver<()>>,
}
