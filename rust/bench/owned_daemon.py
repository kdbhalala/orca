"""Stop only the daemons launched for this synthetic root."""
from pathlib import Path
import os
import signal
import subprocess as sp
import time


def _daemons(folder, binary):
    """PIDs by command line, so one that never became ready is found too."""
    suffix = f" serve --desktop --no-pairing --json --data-dir {folder / 'data'}"
    listing = sp.run(["ps", "-axww", "-o", "pid=,command="],
                     capture_output=True, text=True, check=True).stdout
    found = []
    for line in listing.splitlines():
        if not line.endswith(suffix):
            continue
        pid, command = line.strip().removesuffix(suffix).split(maxsplit=1)
        # A test stand-in runs as `/bin/sh <script inside the fixture>`.
        if Path(command).resolve() != binary.resolve() and str(folder) not in command:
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
