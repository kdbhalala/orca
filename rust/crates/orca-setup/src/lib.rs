//! Workspace setup and archive scripts from `orca.yaml`, ported from
//! `src/shared/workspace-setup`. Repo content is hostile: nothing from it runs without an
//! approval of the exact text.

pub mod policy;
pub mod run;
pub mod runner;
pub mod trust;
mod windows_runner;
pub mod yaml;
