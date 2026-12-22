//! Async PTY host: spawn, resize, write, read, kill with bounded buffers.
//!
//! Mirrors the launch rules of `src/main/daemon/pty-subprocess` (shell choice,
//! cwd safety, base env). VT emulation lives in `orca-terminal`.

mod commands;
mod env;
mod launch;
mod session;
mod shell_integration;
mod windows_shell;

pub use commands::{
    PaneShell, flatten_quick_command, quick_command_input, setup_runner_command,
    setup_script_is_batch,
};
pub use env::{PtyEnvOptions, build_pty_env};
pub use launch::{LaunchError, ShellLaunchPlan, ShellRequest, plan_shell_launch, safe_default_cwd};
pub use session::{
    PtyError, PtyExit, PtyOptions, PtyOutput, PtySession, TerminatePlan, retire_many, spawn,
    spawn_async, spawn_with_sink,
};
pub use shell_integration::{StartupDelivery, install_shell_wrappers};
pub use windows_shell::CapturedLoginCommand;
pub mod bridge;
