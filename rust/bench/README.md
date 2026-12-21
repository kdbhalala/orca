# Process-tree RAM/CPU benchmark

`measure-tree.mjs` samples a process tree (root PID or a launched command) and its
descendants. It reports memory and CPU per process and for the whole tree, as JSON and Markdown.

- Memory: `footprint -j` on macOS (physical footprint); `/proc/<pid>/smaps_rollup` Pss on Linux
  (falls back to VmRSS).
- CPU: change in cumulative CPU time between samples, divided by wall time.
- No npm dependencies. Tested on Node v26.15.0 and the system `ps` (macOS) or `/proc` (Linux).
- Windows is not supported.

## Protocol

- Launch each variant with `ORCA_BACKGROUND_LAUNCH=1` set.
- Run N runs. Each run samples every `--interval` seconds for `--duration` seconds.
- Samples before `--warmup` seconds are dropped.
- With 2+ variants, runs interleave: run 1 is A,B; run 2 is B,A.
- Per run: median memory and CPU per process and for the tree.
- Across runs: median, and 95% CI of the median (percentile bootstrap, 10,000 resamples, fixed seed).
- Each run stops the whole process group (SIGTERM, then SIGKILL after 5 s).

The gate protocol is 10 runs, 120 s idle, `--warmup 10`. Use it for real comparisons.

## Usage

Run from the repo root.

Compare two commands with the gate protocol:

```sh
node rust/bench/measure-tree.mjs run \
  --variant 'a=<command A>' --variant 'b=<command B>' \
  --runs 10 --duration 120 --warmup 10 --out ./bench-results/ab
```

Measure one command:

```sh
node rust/bench/measure-tree.mjs run --cmd '<command>' --runs 10 --duration 120 --out ./bench-results/one
```

Attach to an existing PID (read-only; the harness does not signal it):

```sh
node rust/bench/measure-tree.mjs attach --pid <pid> --duration 120 --out ./bench-results/attach
```

Startup probe: time from launch until a readiness condition, median of N runs.
Use `--ready-socket <path>` (the command creates a Unix socket there) or
`--ready-line <regex>` (a line on stdout matches the regex):

```sh
node rust/bench/measure-tree.mjs startup --variant 'a=<command>' \
  --ready-line '^ready' --runs 10 --out ./bench-results/startup
node rust/bench/measure-tree.mjs startup --cmd '<command>' \
  --ready-socket /tmp/example.sock --runs 10 --out ./bench-results/startup-sock
```

Options and defaults: `--runs 10`, `--duration 120`, `--warmup 10`, `--interval 1`,
`--cooldown 2` (seconds between runs), `--timeout-ms 10000` (startup only), `--out ./bench-results`.

Output: `<out>/results.json` (or `attach.json`, `startup.json`) and the matching `.md`.
The JSON holds every raw sample. Do not commit `bench-results/`; it is local output.

Rules for any run:

1. Do not run the harness against the user's running Orca app or its data directory.
2. Close other heavy apps before a gate run. Background load moves the numbers.

## Smoke test

Command run (2 runs, 30 s duration, default 10 s warmup, 2 s cooldown, interleaved):

```sh
ORCA_BACKGROUND_LAUNCH=1 node rust/bench/measure-tree.mjs run \
  --variant 'sleep=sleep 130' \
  --variant 'alloc50=node rust/bench/fixtures/alloc.mjs 50' \
  --runs 2 --duration 30 --cooldown 2 --out ./bench-results/smoke
```

`rust/bench/fixtures/alloc.mjs <MB>` holds `<MB>` of touched memory and idles. Platform: macOS 27.3, Node v26.15.0.

| Variant | Process | Memory median (MiB) | Memory 95% CI (MiB) | CPU % median |
| --- | --- | ---: | --- | ---: |
| sleep 130 | sleep | 1.0 | 1.0 to 1.0 | 0.00 |
| sleep 130 | **Whole tree** | 1.0 | 1.0 to 1.0 | 0.00 |
| alloc.mjs 50 | node | 62.4 | 62.3 to 62.4 | 0.00 |
| alloc.mjs 50 | **Whole tree** | 62.4 | 62.3 to 62.4 | 0.00 |

The 50 MB script adds about 61 MiB over `sleep`. Node itself uses about 12 MiB, so the 50 MiB
buffer plus Node overhead matches the expected size. This smoke test uses 2 runs, so the CIs are narrow
and not a gate result. The CPU values are near zero because both workloads are idle.

## Limits

- macOS `ps` reports CPU time in 10 ms steps. Idle CPU below about 0.1% reads as 0.00.
- `footprint` needs the process owner's permissions. Attach only to your own processes.
- Each sample costs one `ps` or `/proc` scan plus one `footprint` call. Keep `--interval` at 1 s or more.
- Bootstrap CIs with 2 runs are not meaningful. Use 10 runs for gate numbers.
