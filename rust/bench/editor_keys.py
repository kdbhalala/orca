#!/usr/bin/env python3
"""Editor key-to-paint p99 and CPU, base against new, alternated (release gate builds).

  Build both revisions with the same gate.rs and gate/syntax_samples.rs harness.
  Each run uses 100 keys per phase and one idle second per fixture.
  editor_keys.py --base <dir with orca-app and orcad> --new <dir> [--runs 3]
"""
import argparse
import os
import statistics
import subprocess as sp
import tempfile
import time
from pathlib import Path

from journeys import DEFAULT_TMP_PARENT, minimal_env
from owned_daemon import stop_daemon


def fixtures(folder: Path) -> dict[str, Path]:
    line = "fn item_{i}() {{ let value = \"text {i}\"; }} // note {i}\n"
    small = folder / "lines5000.rs"
    small.write_text("".join(line.format(i=i) for i in range(5000)))
    big = folder / "mb1.rs"
    text = "".join(line.format(i=i) for i in range(20000))
    big.write_text(text[: 1 << 20])
    single = folder / "single.json"
    single.write_text('{"value":"' + "a" * ((1 << 20) - 12) + '"}')
    markdown = folder / "inline.md"
    # Each of 200 blocks has 22 list items and a three-line Rust fence.
    markdown.write_text("".join(
        "".join(f"- **Item {i}.{j}** with [link](https://example.org) and *emphasis*.\n" for j in range(22))
        + f"~~~rust\nfn f_{i}() {{ let value = 42; }}\n~~~\n"
        for i in range(200)
    ))
    return {"Markdown": markdown, "5000 lines": small, "1 MiB": big, "1 MiB single line": single}


def run(binary: Path, file: Path) -> dict[str, float]:
    with tempfile.TemporaryDirectory(prefix="orca-ek-", dir=DEFAULT_TMP_PARENT) as td:
        folder = Path(td).resolve()
        for sub in ("home", "tmp", "xdg-config", "xdg-data", "xdg-cache", "data", "instance"):
            (folder / sub).mkdir()
        env = minimal_env(folder, "edit-perf", folder, None)
        env.update(GATE_MODE="edit-perf", GATE_FILE=str(file))
        env.pop("GATE_SHOTS")
        copy = folder / file.name
        copy.write_bytes(file.read_bytes())
        env["GATE_FILE"] = str(copy)
        try:
            out = sp.run(
                [str(binary)], cwd=folder, env=env, capture_output=True, text=True, timeout=120
            )
        finally:
            stop_daemon(folder, binary.with_name("orcad"))
    result = {}
    for line in out.stdout.splitlines():
        name, _, value = line.partition(" ")
        if name in ("typing", "find"):
            times = sorted(float(x) for x in value.strip("[]").split(","))
            result[f"{name} p99 ms"] = times[int(len(times) * 0.99) - 1]
            result[f"{name} p50 ms"] = times[len(times) // 2]
        elif name.endswith("_cpu"):
            result[f"{name} s"] = float(value)
    if "idle_cpu s" not in result:
        raise SystemExit(f"run failed ({out.returncode}): {out.stderr[-2000:]}")
    return result


def samples(binary: Path, shots: Path | None = None) -> float:
    with tempfile.TemporaryDirectory(prefix="orca-syntax-", dir=DEFAULT_TMP_PARENT) as td:
        folder = Path(td).resolve()
        for sub in ("home", "tmp", "xdg-config", "xdg-data", "xdg-cache", "data", "instance"):
            (folder / sub).mkdir()
        env = minimal_env(folder, "syntax", shots or folder, None)
        env["GATE_MODE"] = "syntax-shots" if shots else "syntax-memory"
        try:
            with sp.Popen([str(binary)], cwd=folder, env=env, stdout=sp.DEVNULL) as app:
                if not shots:
                    deadline = time.monotonic() + 20
                    while not (folder / "sample.yaml").exists():
                        if app.poll() is not None or time.monotonic() >= deadline:
                            raise RuntimeError("Five files did not open")
                        time.sleep(0.05)
                    time.sleep(1.5)
                    rss = int(sp.check_output(["ps", "-o", "rss=", "-p", str(app.pid)]))
                if app.wait(timeout=30):
                    raise RuntimeError("Sample run failed")
                return 0 if shots else rss / 1024
        finally:
            stop_daemon(folder, binary.with_name("orcad"))


def main() -> None:
    parser = argparse.ArgumentParser()
    parser.add_argument("--base", required=True)
    parser.add_argument("--new", required=True)
    parser.add_argument("--runs", type=int, default=3)
    args = parser.parse_args()
    binaries = {"base": Path(args.base) / "orca-app", "new": Path(args.new) / "orca-app"}
    print("load", os.getloadavg())
    with tempfile.TemporaryDirectory(dir=DEFAULT_TMP_PARENT) as td:
        for label, file in fixtures(Path(td)).items():
            runs: dict[str, list[dict[str, float]]] = {"base": [], "new": []}
            for _ in range(args.runs):
                for side, binary in binaries.items():
                    runs[side].append(run(binary, file))
            print(f"== {label} (median of {args.runs}, base | new)")
            for key in runs["base"][0]:
                base, new = (statistics.median(r[key] for r in runs[s]) for s in ("base", "new"))
                print(f"{key:<16} {base:8.2f} | {new:8.2f}")
    memory = [{side: samples(binary) for side, binary in binaries.items()} for _ in range(args.runs)]
    for side in binaries:
        print(f"{side} five files RSS MiB {statistics.median(r[side] for r in memory):.2f}")
    print("load", os.getloadavg())


if __name__ == "__main__":
    main()
