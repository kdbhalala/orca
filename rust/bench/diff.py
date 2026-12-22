"""Run the hidden diff gate against two instrumented release builds."""
import os
import statistics
import subprocess
import sys
import tempfile
from pathlib import Path

from phase2 import APP, environment, stop_daemon


def run(binary, count, shots=None):
    with tempfile.TemporaryDirectory() as folder:
        root = Path(folder)
        env = environment(root, "diff", GATE_DIFF_COUNT=str(count))
        if shots:
            env["GATE_SHOTS"] = str(shots)
        def git(*args):
            subprocess.run(["git", "-c", "core.fsmonitor=false", *args], cwd=root,
                           env=env, check=True, stdout=subprocess.DEVNULL)
        git("init", "-q")
        for i in range(count):
            path = root / f"file{i}.rs"
            if not shots or i != 2:
                path.write_text("".join(f"const LIMIT_{n}: usize = 10;\n"
                                        for n in range(5 if shots else 5000 // count)))
        if shots:
            with (root / "file0.rs").open("a") as long:
                long.write('const LIMIT_5: usize = 10; // ' + "wrapped é漢字 text " * 16 + "\n")
        git("add", ".")
        git("-c", "user.name=Gate", "-c", "user.email=gate@example.invalid", "commit", "-qm", "base")
        for i in range(count):
            path = root / f"file{i}.rs"
            if shots and i == 1:
                path.unlink()
            elif shots and i == 2:
                path.write_text("pub fn retry() -> bool { true }\n")
            else:
                path.write_text(path.read_text().replace("10;", "25;"))
        try:
            out = subprocess.check_output([binary], cwd=root, env=env, text=True)
            if shots:
                print("".join(f"{l}\n" for l in out.splitlines() if l.startswith("copied ")))
            else:
                row = next(line for line in out.splitlines() if line.startswith("diff "))
                return list(map(float, row.split()[1:]))
        finally:
            stop_daemon(root, binary.with_name("orcad"))


if __name__ == "__main__":
    base = Path(sys.argv[1]).resolve()
    shots = Path(sys.argv[2]).resolve()
    shots.mkdir(exist_ok=True)
    run(APP, 3, shots)
    print("first_ms loaded_ms p99_ms hidden_window_overruns idle_percent rss_kib draw_p99_ms present_callback_p99_ms draw_over_budget cpu_p99_ms cpu_at_draw_p99_ms footprint_mib live_refresh_percent", flush=True)
    for count in (1, 100):
        results = {"base": [], "current": []}
        print(count, os.getloadavg(), flush=True)
        for _ in range(3):
            for name, binary in [("base", base), ("current", APP)]:
                metrics = run(binary, count)
                print(name, metrics, flush=True)
                results[name].append(metrics)
        for name, values in results.items():
            print("median", name, list(map(statistics.median, zip(*values))), flush=True)
