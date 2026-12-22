//! Git CLI runner, gix read path, worktrees, and diff engine for Orca.
//!
//! This module set is the T20 CLI runner: admission control, env hardening, cancellation,
//! output caps, host routing hooks, and typed parsers for the Phase 1 calls.

pub mod admission;
mod calls;
pub mod command;
pub mod env;
pub mod error;
pub mod parse;
pub mod review;
pub mod runner;
pub mod version;

pub use admission::{Admission, AdmissionConfig, Permit, Tier};
pub use calls::{RepoInfo, status_from_bytes};
pub use command::{
    DEFAULT_MAX_BUFFER, GitCommand, GitHostRouter, GitOutput, HostTarget, LocalOnlyRouter,
    ProcessSpec,
};
pub use error::GitError;
pub use runner::GitRunner;
pub use version::GitVersion;
mod emoji;
mod fast;
#[cfg(windows)]
mod job;
pub mod source_control;
pub mod worktrees;
