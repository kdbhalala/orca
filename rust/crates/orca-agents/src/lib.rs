//! Agent status state machine and supporting pure logic.
//!
//! The state machine has no IO, no GPUI and no wall-clock reads: callers pass
//! timestamps explicitly so transitions remain deterministic and fast.

pub mod claude;
pub mod hooks;
pub mod install;
pub mod status;
