# Orca Rust Workspace

Full-Rust backend, daemon, and CLI workspace for Orca. UI (GPUI) crates are intentionally omitted until Phase 2.

## Layout

- `crates/orca-core`: shared domain types, IDs, errors, and process-host contracts
- `crates/orca-db`: SQLite (`rusqlite`) pool, WAL config, and migrations
- `crates/orca-rpc`: wire-compatible RPC transport, auth, and dispatcher
- `crates/orca-pty`: PTY launch planning and `pty-bridge-v1` client
- `crates/orca-terminal`: headless VT engine (`alacritty_terminal`)
- `crates/orca-git`: `git` CLI runner, `gix` read path, worktrees, and diffs
- `crates/orca-fs`: filesystem ops, watching, search, and port scanning
- `crates/orca-daemon`: terminal daemon server and live handover protocol
- `crates/orca-ssh`: SSH client, SFTP, forwarding, and managed remote server
- `crates/orca-wsl`: WSL host integration
- `crates/orca-os`: OS secrets, notifications, tray, clipboard, power, and updater
- `crates/orca-orcad`: headless server binary (`orcad`)
- `crates/orca-cli`: `orca` CLI binary (`clap`)

## Linking Existing `native/` Crates

Existing crates under `native/` keep their own standalone Cargo manifests and release build scripts, so they are **not** workspace members:

- `native/orca-terminal-host` (linked later from `crates/orca-pty` via path dep or invoked as a bundled binary)
- `native/orca-sidecar` (convert to `lib.rs` + thin `main.rs` in T25, then depend from `crates/orca-fs` via `path = "../../../native/orca-sidecar"`)
- `native/windows-agent-hook` (kept standalone binary)
- `native/windows-cli-launcher` (kept standalone binary/pattern reference)

When adding a path dependency to a `native/` crate, match its license/dependency policy in `deny.toml` and avoid duplicating its `target/` directory inside `rust/target/` where not needed.

## Common Commands

```sh
cd rust
cargo build --workspace
cargo build --release -p orca-orcad
cargo build --release -p orca-orcad --features mimalloc
cargo build --profile release-small -p orca-cli
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace
cargo fmt --all -- --check
```

Note on toolchains: `rust-toolchain.toml` pins `1.100.1` for `rustup`. Homebrew `rustc` ignores `rust-toolchain.toml`; install `1.100.1` if using `rustup`.

## Profiles

- `dev`: dependencies compiled at `opt-level = 1` for responsive terminal/SQLite dev builds.
- `release`: `opt-level = 3`, `lto = "thin"`, `codegen-units = 1`, `strip = true`.
- `release-small`: `opt-level = "z"`, `lto = true`, `codegen-units = 1`, `strip = true`, `panic = "abort"` (for CLI helpers).

## Allocator

`orca-orcad` exposes an optional `mimalloc` feature (`--features mimalloc`) to benchmark `mimalloc` against the platform allocator. Keep it opt-in until RSS/latency benchmarks confirm a win.

## Future CI Notes (T81)

CI workflows are not modified in T01. In T81, wire:

- `cargo fmt --all -- --check`
- `cargo clippy --workspace --all-targets -- -D warnings`
- `cargo nextest run --workspace` (or `cargo test --workspace`)
- `cargo deny check` using `rust/deny.toml`
- Linux x64/arm64 release builds inside an Ubuntu 20.04 container (`glibc <= 2.31` verification)
- Binary size and idle RSS checks for `orca-orcad` (Phase 1 gate: <= 45 MiB idle, RPC ready <= 150 ms)
