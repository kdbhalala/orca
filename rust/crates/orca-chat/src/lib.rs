//! The stored chat journal of Claude sessions: today's `agent-session-domain.db`, written and read.
//! See docs/full-rust-plan/chat-journal.md. Never log item bodies.

mod open;
mod read;
mod rows;
mod text;
mod translate;
mod writer;

#[cfg(test)]
mod golden;

pub use read::Cursor;
pub use writer::{Decision, Journal};

pub const DATABASE_FILE: &str = "agent-session-domain.db";

#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("Another process is writing the chat journal")]
    Locked,
    #[error("The chat journal has schema {0}; this build reads and writes only schema 2")]
    Schema(i64),
    #[error("An older chat journal exists here; this build cannot import it")]
    Legacy,
    #[error("The chat journal is not available: {0}")]
    Db(#[from] orca_db::Error),
    #[error("The chat journal is not available: {0}")]
    Sql(#[from] rusqlite::Error),
    #[error("The chat journal is not available: {0}")]
    Io(#[from] std::io::Error),
    #[error("Unknown chat")]
    Unknown,
}

pub(crate) fn now_ms() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_millis() as i64)
}
