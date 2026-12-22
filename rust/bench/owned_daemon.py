"""Stop only the daemons launched for this synthetic root."""
from pathlib import Path
import os
import signal
import subprocess as sp
import time


def _daemons(folder, binary):
    """PIDs by command line, so one that never became ready is found too."""
    raw = Path(folder)
    resolved = raw.resolve()
    data_dirs = {str(raw / "data"), str(resolved / "data")}
    folder_strs = {str(raw), str(resolved)}
    bin_resolved = binary.resolve()
    listing = sp.run(["ps", "-axww", "-o", "pid=,command="],
                     capture_output=True, text=True, check=True).stdout
    found = []
    for line in listing.splitlines():
        parts = line.strip().split(maxsplit=1)
        if len(parts) != 2:
            continue
        pid, full = parts
        matched_dir = next((d for d in data_dirs if f"--data-dir {d}" in full), None)
        if matched_dir is None:
            continue
        # Ensure we match the exact path token (end of line or followed by whitespace).
        after = full.split(f"--data-dir {matched_dir}", 1)[1]
        if after and not after[0].isspace():
            continue
        cmd = full.split(maxsplit=1)[0]
        # A test stand-in runs as `/bin/sh <script inside the fixture>`.
        if Path(cmd).resolve() != bin_resolved and not any(f in full for f in folder_strs):
            raise RuntimeError(f"Fixture daemon identity mismatch for PID {pid}")
        found.append(int(pid))
    return found


def stop_daemon(folder, binary):
    for sig in (signal.SIGTERM, signal.SIGKILL):
        for pid in _daemons(folder, binary):
            try:
                os.kill(pid, sig)
            except ProcessLookupError:
                pass
        for _ in range(250):
            if not _daemons(folder, binary):
                return
            time.sleep(.01)
    raise RuntimeError("Fixture daemon did not exit")
