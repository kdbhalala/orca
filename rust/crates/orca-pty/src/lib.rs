//! Async PTY host: spawn, resize, write, read, kill with bounded buffers.
//!
//! Mirrors the launch rules of `src/main/daemon/pty-subprocess` (shell choice,
//! cwd safety, base env). VT emulation lives in `orca-terminal`.

mod env;
mod launch;
mod session;

pub use env::{PtyEnvOptions, build_pty_env};
pub use launch::{LaunchError, ShellLaunchPlan, ShellRequest, plan_shell_launch, safe_default_cwd};
pub use session::{PtyError, PtyExit, PtyOptions, PtyOutput, PtySession, spawn, spawn_async};
pub mod bridge;
