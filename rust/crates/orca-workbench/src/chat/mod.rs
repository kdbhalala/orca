//! The chat tab: a Claude conversation that orcad runs and stores (`docs/full-rust-plan/chat-view.md`).

#[cfg(feature = "gate")]
mod gate;
mod io;
pub mod model;
mod render;
mod render_asks;
mod rows;
mod tabs;
mod view;

#[cfg(feature = "gate")]
pub use gate::TEST_CLIPBOARD;
pub(crate) use io::close_session;
pub use tabs::OnChatStatus;
pub use view::{ChatView, ChatViewEvent};
