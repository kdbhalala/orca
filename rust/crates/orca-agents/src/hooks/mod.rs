//! Agent hook listener (T45): the loopback endpoint agent CLIs post lifecycle events to,
//! and the per-terminal reduction of those events into the status record.

mod events;
mod listener;
mod preview;

pub use events::{HookEvent, HookPane, HookResult, Provider};
pub use listener::{HOOK_BODY_MAX_BYTES, HookListener, HookPaneRegistration};

#[cfg(test)]
mod tests;
