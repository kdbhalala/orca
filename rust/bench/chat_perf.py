#!/usr/bin/env python3
"""Chat view measurements. macOS only.

Build orca-app and orcad in release with the gate feature, then:
  CARGO_TARGET_DIR=... python3 bench/chat_perf.py <folder with the base orca-app and orcad>
"""
import json, math, os, shutil, statistics, subprocess as sp, sys, tempfile, time
from pathlib import Path
bench = Path(__file__).resolve().parent
import phase2
from owned_daemon import stop_daemon
repo = bench.parents[1]
rel = Path(os.environ["CARGO_TARGET_DIR"]) / "release"
base = Path(sys.argv[1])
p99 = lambda v: sorted(v)[max(0, math.ceil(len(v)*.99)-1)]
med = statistics.median
with tempfile.TemporaryDirectory(dir="/Volumes/KD/Dev") as td:
    root = Path(td).resolve()
    tools = root/"tools"; tools.mkdir()
    shutil.copy(repo/"rust/crates/orca-orcad/tests/fake_claude.py", tools/"claude"); (tools/"claude").chmod(0o755)
    home = root/"chat"; home.mkdir(); (home/".fake-chat").touch()
    def go(mode):
        env = phase2.environment(home, mode, ORCA_SKIP_LOGIN_SHELL_PATH="1")
        env["PATH"] = f"{tools}:{env['PATH']}"
        out = {}
        try:
            r = sp.run([rel/"orca-app"], cwd=home, env=env, capture_output=True, text=True, timeout=900)
            if r.returncode: raise RuntimeError(r.stderr[-3000:])
            for line in r.stdout.splitlines():
                k, _, v = line.partition(" ")
                if k != "mark": out[k] = json.loads(v)
        finally:
            stop_daemon(home, rel/"orcad")
        return out
    started = time.monotonic(); go("chat-seed"); print("seed seconds", round(time.monotonic()-started), flush=True)
    runs = [go("chat-perf") for _ in range(3)]
    for r in runs:
        print(json.dumps(dict(open_5000_ms=r["open_5000"], rss_1000_mib=r["rss_1000"],
            scroll_p99=p99(r["scroll_frames"]), stream_p99=p99(r["stream_frames"]), stream_frames=len(r["stream_frames"]), key_p99=p99(r["keys"]))))
    print("MEDIAN", json.dumps({k: round(med(f(r) for r in runs), 2) for k, f in dict(
        open_5000_ms=lambda r: r["open_5000"], rss_1000_mib=lambda r: r["rss_1000"],
        scroll_p99=lambda r: p99(r["scroll_frames"]), stream_p99=lambda r: p99(r["stream_frames"]), key_p99=lambda r: p99(r["keys"])).items()}))
    # No chat: startup, memory, idle CPU, base against new.
    data = root/"empty"; data.mkdir()
    idle = {"base": [], "new": []}
    for i in range(3):
        for name, folder in (("base", base), ("new", rel)):
            phase2.ORCAD = folder/"orcad"
            idle[name].append(phase2.run(root, "idle", data, folder/"orca-app"))
    for name, folder in (("base", base), ("new", rel)):
        v = idle[name]
        print("IDLE", name, json.dumps({
            "startup_ready_ms": round(med(x["startup"]["ready"] for x in v), 1),
            "rss_mib": round(med(x["rss"] for x in v), 1), "footprint_mib": round(med(x["footprint"] for x in v), 1),
            "cpu_pct": round(med(x["cpu"] for x in v), 3),
            "orca_app_bytes": (folder/"orca-app").stat().st_size, "orcad_bytes": (folder/"orcad").stat().st_size}))
