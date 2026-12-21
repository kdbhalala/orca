# Terminal ownership and restart limits

**Restarting the process loses local sessions.** T16 must decline live handover while the registry owns PTYs or a creation is pending.
Keep the old process alive until sessions finish. Do not advertise v75 handover support.

The TypeScript contract lives in `src/main/daemon/protocol/daemon-protocol-version.ts` and `src/main/daemon/terminal-host/terminal-host-handover.ts`.
Protocol 75 requires a detached native host that survives both daemons.
The old controller fences output with prepareHandover and writes a version 2 bundle.
The replacement authenticates to the same host, claims the controller with the handover ID and requests buffered startup.
It reconciles live and exited sessions, restores checkpoints and tombstones, then calls resumeStream.
The host must retain bytes and exits throughout the transfer.

T11's spawn_async owns the master, reader, writer and child waiter inside this process.
Its bridge module provides frame codecs and commands. It has no detached owner lifecycle or controller that can adopt an existing local PTY.
T05 ProcessHost runs finite commands and drains their output to completion. It cannot transfer interactive handles.
T12's ANSI snapshot omits the full parser and the compressed checkpoint contract from
`src/main/daemon/sessions/session-handover-state.ts`. A snapshot alone cannot establish a lossless boundary.

To enable v75, start each PTY under the detached host from creation.
Implement authenticated controller adoption, endpoint validation, creation fencing, rollback and version 2 checkpoint conversion before enabling restart.
Verify an output burst and child exit during the fence across two real daemon processes.

## T16 integration

Keep one Registry for the lifetime of the daemon. Session IDs are local to that registry.
Authorize callers before invoking it. Each attach captures a snapshot and subscribes in the same session task.
Send the snapshot first. Drain frames only when the transport has credit under `rust/spec/rpc/TRANSPORT.md` section 6.
Each viewer can retain 32 frames, each with up to 64 KiB of PTY output plus parsed events.
A full queue removes that subscriber. After queued frames drain, Lagged requires a fresh attach.
Drop the attachment on disconnect. Exit follows the final PTY output. Kill requests a signal and returns before exit.
Write success means T11 queued input. It does not confirm delivery to the foreground process.
The separate 16-entry terminal reply queue drops excess device replies if a child stops reading.

## Benchmark

Run `ORCA_BACKGROUND_LAUNCH=1 cargo run --release -p orca-daemon --example sessions` from `rust/` on Unix.
The example creates 50 local 80×24 sessions with a 5,000-row cap, one readiness marker and no accumulated scrollback.
After three seconds, T05 ProcessHost runs ps to measure total parent RSS, excluding child programs.
Attach measures the interval until the in-memory snapshot is available. It excludes RPC encoding and rendering.
The example alternates 1,000 one-byte echoes through a raw PTY and 1,000 through the registry.
Both use cat with terminal echo disabled. It also checks resize, reattach and cleanup.

An earlier sequential sample on shared macOS arm64 measured 2.483 ms session p99 against 0.216 ms raw.
That exceeded the 2 ms overhead target. The final benchmark interleaves samples to reduce load differences.

Three interleaved runs on macOS arm64 met all three targets.

| Run | RSS KiB | Maximum attach µs | Raw p99 µs | Session p99 µs | Difference µs |
| --- | ------: | ----------------: | ---------: | -------------: | ------------: |
| 1   |   12640 |           558.500 |     82.417 |        119.500 |        37.083 |
| 2   |   12640 |            75.250 |     44.208 |         54.084 |         9.876 |
| 3   |   12656 |           423.083 |    245.334 |        261.583 |        16.249 |
