"""macOS. Build orca-app --release --features gate,runtime-shaders first."""
import json
import statistics
import subprocess as sp
import tempfile
import time
from pathlib import Path

binary = Path(__file__).resolve().parents[1] / "target/release/orca-app"


def sample(pid):
    rows = {}
    todo = [pid]
    while todo:
        child = todo.pop()
        name, rss, cpu = sp.check_output(
            ["ps", "-p", str(child), "-o", "ucomm=,rss=,time="], text=True
        ).split()
        minutes, seconds = cpu.split(":")
        rows[child] = dict(name=name, rss=int(rss)/1024, cpu=int(minutes)*60+float(seconds))
        children = sp.run(["pgrep", "-P", str(child)], capture_output=True, text=True)
        todo.extend(map(int, children.stdout.split()))
    return rows


def run(mode):
    with tempfile.TemporaryDirectory(dir=binary.parents[1]) as folder:
        root = Path(folder)
        env = dict(HOME=folder, TMPDIR=folder, PATH="/usr/bin:/bin",
                   ORCA_BACKGROUND_LAUNCH="1", ORCA_WORKBENCH_DATA_DIR=str(root/"data"),
                   GATE_MODE=mode, GIT_CONFIG_NOSYSTEM="1")
        if mode == "loaded":
            for i in range(5):
                (root/f"file{i}.rs").touch()
            for args in [["init", "-q"], ["add", "."]]:
                sp.run(["git", *args], cwd=root, env=env, check=True)
            for path in root.glob("*.rs"):
                path.write_text("fn fixture() {}\n"*1000)
        if mode == "traffic":
            with (root/"payload").open("wb") as out:
                for i in range(1000):
                    out.write((f"{i:04}"+"x"*75+"\n").encode()*1250)
        start = time.monotonic()
        with sp.Popen([binary, "--phase2-gate"], cwd=root, env=env,
                      stdout=sp.PIPE, text=True) as proc:
            try:
                if proc.stdout.readline().strip() != "ready":
                    raise RuntimeError("Missing prompt")
                elapsed = (time.monotonic()-start)*1000
                if mode == "startup":
                    return elapsed
                if mode == "traffic":
                    data = dict(line.split(" ", 1) for line in proc.stdout)
                    return {k: json.loads(data[k]) for k in ("cat", "keys", "frames")}
                if proc.stdout.readline().strip() != "settle":
                    raise RuntimeError("Fixture failed")
                time.sleep(60)
                before = sample(proc.pid)
                start = time.monotonic()
                time.sleep(30)
                rows = sample(proc.pid)
                duration = time.monotonic()-start
                report = root/"physical.json"
                sp.run(["footprint", "--noCategories", "-j", report, *map(str, rows)], check=True,
                       stdout=sp.DEVNULL)
                for entry in json.loads(report.read_text())["processes"]:
                    rows[entry["pid"]]["physical"] = entry["footprint"]/2**20
                for pid, row in rows.items():
                    row["cpu"] = 100*(row["cpu"]-before[pid]["cpu"])/duration
                return dict(processes=rows, **{k: sum(r[k] for r in rows.values())
                                               for k in ("cpu", "rss", "physical")})
            finally:
                if proc.poll() is None:
                    proc.terminate()


if __name__ == "__main__":
    if b"GATE_MODE" not in binary.read_bytes():
        raise SystemExit("Rebuild orca-app with the gate feature")
    times = [run("startup") for _ in range(10)]
    result = dict(startup_ms=times, median=statistics.median(times), p99=max(times))
    for mode in ("traffic", "idle", "agents", "loaded"):
        result[mode] = run(mode)
    print(json.dumps(result))
