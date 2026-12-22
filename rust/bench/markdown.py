"""Markdown preview gate: `markdown.py <shot folder>` then three measured runs."""
import os
import statistics
import subprocess
import sys
import tempfile
from pathlib import Path

from phase2 import APP, environment, stop_daemon


def run(binary, mode, **extra):
    with tempfile.TemporaryDirectory() as folder:
        root = Path(folder)
        try:
            return subprocess.check_output(
                [binary], cwd=root, env=environment(root, mode, **extra), text=True)
        finally:
            stop_daemon(root, binary.with_name("orcad"))


if __name__ == "__main__":
    shots = Path(sys.argv[1]).resolve()
    shots.mkdir(exist_ok=True)
    run(APP, "md-shots", GATE_SHOTS=str(shots))
    print("first_ms draw_p99_ms frame_p99_ms present_p99_ms hidden_window_overruns "
          "idle_percent rss_before_mib rss_md_mib rss_md_closed_mib rss_png_mib "
          "rss_png_closed_mib rss_after_3_more_cycles_mib", flush=True)
    rows = []
    for _ in range(3):
        print("load", os.getloadavg(), flush=True)
        out = run(APP, "md-perf")
        row = next(line for line in out.splitlines() if line.startswith("markdown "))
        rows.append(list(map(float, row.split()[1:])))
        print(rows[-1], flush=True)
    print("median", list(map(statistics.median, zip(*rows))), flush=True)
