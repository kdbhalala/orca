//! The chat tab: a Claude conversation that orcad runs and stores (`docs/full-rust-plan/chat-view.md`).

mod io;
pub mod model;
mod render;
mod render_asks;
mod rows;
mod tabs;
mod view;

pub(crate) use io::close_session;
pub use tabs::OnChatStatus;
pub use view::{ChatView, ChatViewEvent};
