# Phase 2 gate

**Status: open.** The hidden-window run meets the idle RAM target and the warm startup target.
The first launch of a new binary misses 400 ms.
The key-to-glyph and dropped-frame gates need a visible display, which this run did not use.

- Date: December 22, 2026
- Machine: Apple M4 MacBook Air, 16 GiB, Darwin 27.3.0 arm64
- Commit measured: `423a9d6472d`, release profile, features `gate,runtime-shaders`
- Load: other agents shared the machine. The load average was 12.23 at the start.

| Gate                                  | Target           | Measured with a hidden window                  | Verdict                                       |
| ------------------------------------- | ---------------- | ---------------------------------------------- | --------------------------------------------- |
| Whole-app idle RAM                    | ≤ 120 MiB        | 63.3 MiB footprint, 93.0 MiB RSS (median of 5) | Pass hidden, on-screen RAM unverified         |
| Startup, warm                         | ≤ 400 ms         | 167.5 ms median, 170.6 ms p99 (30 runs)        | Pass, except display latency                  |
| Startup, first launch of a new binary | ≤ 400 ms         | 466.5 ms median, 655.2 ms maximum (5 runs)     | **Fail**                                      |
| Key to glyph p99                      | ≤ 8 ms           | 2.87 ms to the submitted frame (200 keys)      | Unverified on screen                          |
| Dropped frames at 120 fps             | 0                | 1 missed tick in 500, longest frame 5.81 ms    | **Not met** in this run, unverified on screen |
| `cat` throughput                      | ≥ Electron WebGL | 100 MB in 0.651 s, 153.5 MB/s                  | Unverified, no recorded Electron number       |

## Memory and CPU

Each case settled for 60 s. CPU then covers 30 s and is a percentage of one core.

| Case                                       | App RSS / footprint (MiB) | Shells RSS / footprint (MiB) | Total RSS / footprint (MiB) | App CPU |
| ------------------------------------------ | ------------------------- | ---------------------------- | --------------------------- | ------- |
| Idle, one terminal, 3 workspaces           | 88.0 / 59.6               | 4.9 / 3.7                    | 92.9 / 63.3                 | 0.002%  |
| 500 workspaces, 20 working agents          | 92.3 / 59.4               | 4.9 / 3.7                    | 97.2 / 63.1                 | 0.120%  |
| 4 terminals, 5 open files, 5,000-line diff | 101.9 / 71.7              | 19.7 / 14.9                  | 121.6 / 86.6                | 0.002%  |
| `orcad serve`, started separately          | 9.3 / 3.3                 | none                         | 9.3 / 3.3                   | 0.000%  |

The first row shows one of the 5 idle runs. All 5 totals were between 63.2 and 63.7 MiB footprint.

`orca-app` does not start `orcad` yet. Shells are its only children. App, shell and `orcad` together use 66.6 MiB footprint.

The largest parts of the idle app footprint are:

1. IOSurface: 31.8 MiB. This is two window buffers of 2560 × 1600 pixels.
2. Small heap allocations: 15.6 MiB.
3. Graphics driver memory: 3.5 MiB.

### Comparison with Electron

The [recorded Electron baseline](TASKS.md#1-known-measurements-baseline) is 805.5 MiB. Compare it with the footprint, not RSS.
TASKS.md does not name the metric for that number. The [gate protocol](../../rust/bench/README.md) uses physical footprint, so this report assumes footprint.

On that basis the idle app uses 92.1% less memory. The comparison has two differences:

- The baseline used 10 runs of 120 s. This run used 5 runs of 60 s, started at the same time.
- This build has fewer features than Electron Orca.

## Startup

The timer starts before the process is spawned. It ends when the zsh prompt is in the terminal and its frame is submitted.

| Stage reached (median, cumulative) | Warm     | New binary |
| ---------------------------------- | -------- | ---------- |
| `main`                             | 6.6 ms   | 266.8 ms   |
| Window built, first layout done    | 94.5 ms  | 395.8 ms   |
| zsh prompt received                | 164.9 ms | 464.0 ms   |
| Frame submitted                    | 167.5 ms | 466.5 ms   |

The largest part of a first launch is 260 ms before `main` runs. A new file causes it, so macOS checks on the new binary are the likely cause. This run did not prove that.
The slowest first launch also spent 290 ms between `main` and the window. The cause is not known.
No small fix exists in the app code. Measure this again with a signed and notarized bundle.

This build compiles Metal shaders at launch, because this machine lacks the Metal toolchain. A shipping build can use precompiled shaders.

## Method

`rust/bench/phase2.py` starts the real `orca-app` binary and its normal desktop launch path.
`ORCA_BACKGROUND_LAUNCH=1` makes the app an accessory app and opens the AppKit window with `show: false`.
The run stops if AppKit reports the window as visible or the app as active.
Each run uses a temporary home folder and a temporary copy of a catalog that the app's own code filled.

- **Frames:** The script calls AppKit's `displayLayer:` on the view. This runs layout, scene building, `nextDrawable`, encoding and present. A hidden window gets no display ticks, so the script supplies them.
- **Keys:** Each key passes through GPUI key dispatch, the PTY, zsh echo and the terminal's repaint notice. The time ends when the frame is submitted, before the GPU finishes.
- **`cat`:** The app draws while the output arrives. The time ends when the end marker is on the grid.
- **Scroll:** 500 frames scroll 100 lines each through 50,000 lines, at 120 ticks per second. The script counts a tick as missed when the frame ends after the next tick.
- **Scroll repeats:** 3 earlier runs of the same workload missed 0 ticks. The total is 1 missed tick in 2,000. The longest frame in the gate run was 5.81 ms, so late scheduling likely caused the miss.
- **Agents:** The catalog holds 500 folder workspaces. The script sets 20 to Working, and 14 are in view. No agent processes run.
- **p99:** Nearest rank. For 30 or fewer runs it equals the maximum.

An earlier version of this report gave 37.1 MiB idle and 61 ms startup. Those numbers came from an offscreen renderer without an AppKit window, and with `sh` as the shell. Do not use them.

## What this run cannot prove

- **Presentation:** No frame reached a display. Vsync, compositor and scanout delay are not included.
- **Key to glyph on screen:** The wait for the next refresh adds up to 8.3 ms at 120 Hz, or 16.7 ms at 60 Hz. The 8 ms gate can fail on screen.
- **Dropped frames:** Software ticks are not display ticks.
- **GPU memory on screen:** A visible window can hold a third buffer. That adds about 16 MiB at this window size. A larger window needs larger buffers.
- **WindowServer:** Its CPU and memory use for this window is not included.
- **Physical input:** Keyboard and system event delivery are not included.

## Open gaps

1. Run the key, frame and memory cases with a visible window on an isolated display.
2. Record Electron `cat` throughput on the same file.
3. The app keeps 5,000 lines of history by default. The scroll test set 50,000.
4. Repeat idle RAM with 10 runs of 120 s, and with `orcad` started by the app.
5. Run Linux x64 and Windows x64 smoke tests.

## Reproduction

Run from `rust/` on macOS. The script takes about 2 minutes and prints JSON.

```sh
export ORCA_BACKGROUND_LAUNCH=1
cargo build --release -p orca-app -p orca-orcad --features orca-app/gate,orca-app/runtime-shaders
python3 bench/phase2.py
```
