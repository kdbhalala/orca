"""Phase 2 gate on the real orca-app process with a hidden window. macOS only. Prints JSON.

Build first, from rust/:
  cargo build --release -p orca-app -p orca-orcad --features orca-app/gate,orca-app/runtime-shaders
"""
from owned_daemon import stop_daemon
import ctypes
import json
import math
import os
import shutil
import statistics
import subprocess as sp
import sys
import tempfile
import time
from concurrent.futures import ThreadPoolExecutor
from pathlib import Path

RELEASE = Path(os.getenv("CARGO_TARGET_DIR", Path(__file__).resolve().parents[1] / "target")) / "release"
APP, ORCAD = RELEASE / "orca-app", RELEASE / "orcad"
STARTUPS, COLD, IDLES, SETTLE, WINDOW = 30, 5, 5, 60, 30
if os.getenv("ORCA_GATE_QUICK") == "1":
    STARTUPS, COLD, IDLES, SETTLE, WINDOW = 5, 2, 1, 5, 15


def environment(folder, mode, **extra):
    # CFFIXED_USER_HOME keeps AppKit preferences out of the real home folder.
    return dict(ZDOTDIR=str(folder), HISTFILE=str(folder/"history"), HOME=str(folder), CFFIXED_USER_HOME=str(folder), TMPDIR=str(folder),
                PATH="/usr/bin:/bin:/usr/sbin:/sbin", SHELL="/bin/zsh", LANG="en_US.UTF-8",
                ORCA_BACKGROUND_LAUNCH="1", ORCA_WORKBENCH_DATA_DIR=str(folder/"data"),
                GIT_CONFIG_NOSYSTEM="1", GATE_MODE=mode, **extra)


def usage(pid):
    """CPU seconds and idle wakeups from proc_pid_rusage; ps only resolves 10 ms."""
    libc = ctypes.CDLL(None)
    base, info = (ctypes.c_uint32*2)(), (ctypes.c_uint64*32)()
    if libc.mach_timebase_info(base) or libc.proc_pid_rusage(pid, 0, info):
        raise RuntimeError(f"No usage for {pid}")
    # rusage_info_v0: 16-byte uuid, user time, system time, package idle wakeups.
    return (info[2]+info[3])*base[0]/base[1]/1e9, info[4]


def tree(pid):
    rows, todo = {}, [pid]
    while todo:
        child = todo.pop()
        name, rss = sp.check_output(
            ["ps", "-p", str(child), "-o", "ucomm=,rss="], text=True).split()
        cpu, wakeups = usage(child)
        rows[child] = dict(name=name, rss=int(rss)/1024, cpu=cpu, wakeups=wakeups)
        found = sp.run(["pgrep", "-P", str(child)], capture_output=True, text=True)
        todo.extend(map(int, found.stdout.split()))
    return rows


def settled(pid, folder):
    time.sleep(SETTLE)
    before, start = tree(pid), time.monotonic()
    time.sleep(WINDOW)
    rows, seconds = tree(pid), time.monotonic()-start
    report = folder/"footprint.json"
    sp.run(["footprint", "-j", report, *map(str, rows)], check=True, stdout=sp.DEVNULL)
    for entry in json.loads(report.read_text())["processes"]:
        row = rows[entry["pid"]]
        row["footprint"] = entry["footprint"]/2**20
        dirty = {k: v["dirty"]/2**20 for k, v in entry.get("categories", {}).items()}
        row["largest"] = dict(sorted(dirty.items(), key=lambda kv: -kv[1])[:8])
    for pid, row in rows.items():
        row["cpu"] = 100*(row["cpu"]-before[pid]["cpu"])/seconds
        row["wakeups"] = (row["wakeups"]-before[pid]["wakeups"])/seconds
    total = {k: sum(r[k] for r in rows.values()) for k in ("rss", "footprint", "cpu", "wakeups")}
    return dict(processes=list(rows.values()), **total)


def fixture(root, mode, data):
    folder = Path(tempfile.mkdtemp(prefix=mode, dir=root))
    shutil.copytree(data, folder/"data")
    env = environment(folder, mode)
    if mode == "loaded":
        for i in range(5):
            (folder/f"file{i}.rs").touch()
        for args in (["init", "-q"], ["add", "."]):
            sp.run(["git", *args], cwd=folder, env=env, check=True)
        for path in folder.glob("*.rs"):
            path.write_text("fn fixture() {}\n"*1000)
    if mode == "traffic":
        with (folder/"payload").open("wb") as out:
            for i in range(1000):
                out.write((f"{i:04}"+"y"*75+"\n").encode()*1250)
    return folder, env


def run(root, mode, data, binary=APP):
    folder, env = fixture(root, mode, data)
    if "GATE_SHOTS" in os.environ:
        env["GATE_SHOTS"] = os.environ["GATE_SHOTS"]
    launched = time.time()
    with sp.Popen([binary], cwd=folder, env=env, stdout=sp.PIPE, text=True) as proc:
        try:
            marks = {}
            for line in proc.stdout:
                key, _, value = line.strip().partition(" ")
                if key == "mark":
                    name, at = value.split()
                    marks[name] = (float(at)-launched)*1000
                elif key == "settle":
                    return dict(startup=marks, **settled(proc.pid, folder))
                else:
                    marks[key] = json.loads(value)
            if proc.wait() or "ready" not in marks:
                raise RuntimeError(f"{mode} run failed")
            return marks
        finally:
            if proc.poll() is None:
                proc.terminate()
                proc.wait(timeout=5)
            stop_daemon(folder, ORCAD)


def daemon(root):
    folder = Path(tempfile.mkdtemp(prefix="orcad", dir=root))
    args = [ORCAD, "serve", "--data-dir", folder/"data", "--port", "0", "--no-pairing"]
    with sp.Popen(args, cwd=folder, env=environment(folder, ""), stdout=sp.DEVNULL) as proc:
        try:
            return settled(proc.pid, folder)
        finally:
            proc.terminate()


def summary(values):
    ranked = sorted(values)
    p99 = ranked[math.ceil(0.99*len(ranked))-1]
    return dict(n=len(ranked), min=ranked[0], median=statistics.median(ranked), p99=p99, max=ranked[-1])


def stages(runs):
    return {k: summary([r[k] for r in runs]) for k in ("main", "window", "prompt", "ready")}


def main():
    if b"GATE_MODE" not in APP.read_bytes():
        raise SystemExit("Rebuild orca-app with the gate feature")
    # Short path: orcad opens a Unix socket below its data folder.
    with tempfile.TemporaryDirectory(prefix="gate", dir="/tmp") as folder:
        root = Path(folder).resolve()
        seeds = {}
        for count in (3, 500):
            seed = root/f"seed{count}"
            seed.mkdir()
            env = environment(seed, "seed", GATE_WORKSPACES=str(count))
            sp.run([APP], cwd=seed, env=env, check=True, stdout=sp.DEVNULL)
            seeds[count] = seed/"data"
        result = {}
        (root/"orcad").symlink_to(ORCAD)
        cold = []
        for i in range(COLD):
            # A new file makes macOS validate the code signature again, as after an install.
            copy = shutil.copyfile(APP, root/f"orca-app-{i}")
            copy.chmod(0o755)
            cold.append(run(root, "startup", seeds[3], copy))
        result["cold_startup_ms"] = stages(cold)
        result["startup_ms"] = stages([run(root, "startup", seeds[3]) for _ in range(STARTUPS)])
        traffic = run(root, "traffic", seeds[3])
        for key in ("echo", "keys", "cat_frames", "scroll_frames"):
            result[key+"_ms"] = dict(over_8_33=sum(v > 1000/120 for v in traffic[key]),
                                     **summary(traffic[key]))
        result["cat_seconds"] = traffic["cat"]
        result["scroll_missed_ticks"] = traffic["scroll_missed"]
        result["scroll_offset"] = traffic["scroll_offset"]
        with ThreadPoolExecutor() as pool:
            idle = [pool.submit(run, root, "idle", seeds[3]) for _ in range(IDLES)]
            agents = pool.submit(run, root, "agents", seeds[500])
            loaded = pool.submit(run, root, "loaded", seeds[3])
            orcad = pool.submit(daemon, root)
            result["idle"] = [f.result() for f in idle]
            result["agents"], result["loaded"] = agents.result(), loaded.result()
            result["orcad"] = orcad.result()
        for key in ("rss", "footprint", "cpu"):
            result[f"idle_{key}"] = summary([r[key] for r in result["idle"]])
        json.dump(result, sys.stdout, indent=1)


if __name__ == "__main__":
    main()
