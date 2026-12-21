# PTY and VT measurements

Run `ORCA_BACKGROUND_LAUNCH=1 cargo run --release -p orca-pty --example bench` from `rust/` on Unix.

Two runs on a shared macOS arm64 host gave these results. The second run used the final code.

| Measurement                               | First | Final |
| ----------------------------------------- | ----: | ----: |
| PTY alone, MB/s                           |   124 |   229 |
| PTY and VT, MB/s                          |    62 |   130 |
| Empty parked terminal, MiB                |  0.23 |  0.18 |
| Parked terminal with 10,000 rows, MiB     |  1.91 |  1.91 |
| Idle CPU for 10 PTYs, percent of one core | 0.001 | 0.002 |

Both paths read exactly 100,000,000 bytes of colored text through cat at 120 columns and 40 rows.
The fixture uses CRLF and disables PTY output processing to keep byte counts identical.
A headless Node run with the installed node-pty and @xterm/headless processed the same file in 7.232 seconds, or 13.83 MB/s.
It paused at 4 MiB of queued writes and resumed below 2 MiB.
The timer included the final xterm write callback. Neither measurement includes daemon RPC or mobile rendering.

RSS measures the parent process delta across 32 live PTYs with 80 columns and 24 rows.
Call `Engine::park` to compact idle primary history and `IdleEngine::resume` before accessing the grid.
Active grids, alternate screens and frequent style changes can use more memory.
The CPU sample covers 5 seconds of process time. Both results exceed the exact zero target.
The raw PTY measurement falls below the separate 400 MB/s pipe target in T11.
