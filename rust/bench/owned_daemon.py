"""Stop only the daemon launched for this synthetic root."""
from pathlib import Path
import json
import os
import signal
import subprocess as sp
import time


def stop_daemon(folder, binary):
    root = folder / "data"
    discovery = root / "orca-runtime.json"
    if not discovery.exists():
        return
    pid = json.loads(discovery.read_text())["pid"]
    if not isinstance(pid, int) or pid <= 1:
        raise RuntimeError("Invalid fixture PID")
    expected = f" serve --desktop --no-pairing --json --data-dir {root}"
    for sig in (signal.SIGTERM, signal.SIGKILL):
        cmd = sp.run(["ps", "-ww", "-p", str(pid), "-o", "command="],
                     capture_output=True, text=True).stdout.strip()
        if not cmd:
            return
        if not cmd.endswith(expected) or Path(cmd.removesuffix(expected)).resolve() != binary.resolve():
            raise RuntimeError(f"Fixture daemon identity mismatch for PID {pid}")
        os.kill(pid, sig)
        for _ in range(250):
            try:
                os.kill(pid, 0)
            except ProcessLookupError:
                return
            time.sleep(.01)
    raise RuntimeError("Fixture daemon did not exit")
