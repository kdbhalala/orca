# WSL relay

Run these commands from the Rust workspace with the pinned toolchain.

```sh
rustup target add x86_64-unknown-linux-musl aarch64-unknown-linux-musl
for arch in x86_64 aarch64; do
  RUSTFLAGS="-C linker=rust-lld -C target-feature=+crt-static -C strip=symbols" \
    cargo build --release -p orca-wsl --bin orca-wsl-guest --target "$arch-unknown-linux-musl"
  file "target/$arch-unknown-linux-musl/release/orca-wsl-guest"
done
```

Verify static linkage before packaging. Install the matching binary at the absolute guest path passed to `host::Guest`.
The caller supplies a stable instance key, preferred port and token.
Send JSON-RPC bytes through the request channel. The supervisor adds frame headers and handles keepalives.
On a channel error, discard outstanding calls. Drop the event receiver to stop the supervisor.

The guest supports the hook relay sentinel, regular frames and keepalives from
`src/wsl-guest/transport/wire/protocol.ts:8-15,145-180`.
It accepts loopback POST requests with Content-Length and the token header from
`src/wsl-guest/agent-hooks/server/agent-hook-request.ts:50-82`.
File operations trust the host and follow symlinks under the guest home.

## Remaining compatibility checks

Verify distro discovery, WSLENV forwarding, occupied ports, forced termination, restart and idle memory on Windows with WSL.
The guest implements basic hook status mapping and in-memory replay.
Provider-specific admission, process ownership, interrupt handling, persisted spool recovery, full plugin overlays and browser tunnels remain incomplete.
