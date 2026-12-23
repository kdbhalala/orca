//! Agent status state machine and supporting pure logic.
//!
//! No IO, no GPUI, and no wall-clock reads inside the state machine: callers pass
//! timestamps explicitly so transitions remain deterministic and fast.

pub mod hooks;
pub mod status;
