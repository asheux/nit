"""Smoke-test both project search modes and time warm previews in a Unix PTY."""

import argparse
import fcntl
import math
import os
import pty
import select
import signal
import statistics
import struct
import subprocess
import tempfile
import termios
import time
from pathlib import Path

from terminal_resize import BEGIN, CSI, END


def exercise(binary, root, samples):
    # Keep application logs and settings out of the measured project.
    work = root / "project"
    work.mkdir()
    # Only the preview can display these markers. Content search returns
    # the first line of each match, so put the marker on a separate line.
    (work / "cider.txt").write_bytes(b"AAAAAAAAAA\n")
    (work / "ciderx.txt").write_bytes(b"BBBBBBBBBB\n")
    (work / "first.txt").write_bytes(b"cider\nQQQQQQQQQQ\n")
    (work / "second.txt").write_bytes(b"ciderx\nWWWWWWWWWW\n")
    # An unfiltered file list must have a different first result.
    other = work / "assets"
    other.mkdir()
    for i in range(996):
        (other / f"{i:03}.txt").write_bytes(b"plain text only\n" * 64)
    env = {
        "HOME": str(root),
        "PATH": "/usr/bin:/bin",
        "SHELL": "/bin/sh",
        "TERM": "xterm-256color",
        "NIT_NO_VERSION_CHECK": "1",
    }
    subprocess.run(["git", "init", "--quiet"], cwd=work, env=env, check=True)
    master, slave = pty.openpty()
    pending = bytearray()

    def wait_for(marker, keys=b""):
        start = time.monotonic()
        if keys:
            os.write(master, keys)
        while time.monotonic() - start < 10:
            assert app.poll() is None, ("editor exited", app.returncode)
            if not select.select([master], [], [], 0.1)[0]:
                continue
            pending.extend(os.read(master, 65536))
            received = time.monotonic()
            while (stop := pending.find(END)) >= 0:
                frame = pending[:stop]
                del pending[: stop + len(END)]
                assert frame.count(BEGIN) == 1, "unbalanced synchronized frame"
                if marker in CSI.sub(b"", frame.split(BEGIN)[1]):
                    return (received - start) * 1000
        raise AssertionError(f"missing {marker!r} in complete terminal frames")

    try:
        fcntl.ioctl(slave, termios.TIOCSWINSZ, struct.pack("HHHH", 54, 176, 0, 0))
        with subprocess.Popen(
            [binary, "--agents", "local"],
            cwd=work,
            env=env,
            start_new_session=True,
            stdin=slave,
            stdout=slave,
            stderr=slave,
        ) as app:
            try:
                wait_for(b"NITTREE")
                for mode, keys, first, second in [
                    ("Files", b"\x10cider", b"AAAAAAAAAA", b"BBBBBBBBBB"),
                    ("Content", b"\t", b"QQQQQQQQQQ", b"WWWWWWWWWW"),
                ]:
                    wait_for(first, keys)
                    times = []
                    for i in range(-2, samples):
                        # Warm both destinations. Vary the gap between isolated
                        # keystrokes so timing isn't locked to a frame boundary.
                        time.sleep((0.055, 0.071, 0.064)[i % 3])
                        elapsed = (
                            wait_for(first, b"\x7f")
                            if i % 2
                            else wait_for(second, b"x")
                        )
                        if i >= 0:
                            times.append(elapsed)
                    if len(times) % 2:
                        wait_for(first, b"\x7f")
                    print(f"{mode} previews OK")
                    if times:
                        p95 = sorted(times)[math.ceil(0.95 * len(times)) - 1]
                        print(
                            f"Key to preview ({samples} samples): "
                            f"median {statistics.median(times):.2f} ms, p95 {p95:.2f} ms"
                        )
                app.send_signal(signal.SIGINT)
                assert app.wait(timeout=10) == 130, app.returncode
            finally:
                if app.poll() is None:
                    app.kill()
    finally:
        os.close(slave)
        os.close(master)


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("binary", type=Path)
    parser.add_argument(
        "--samples", type=int, default=0, help="time this many previews per mode"
    )
    options = parser.parse_args()
    with tempfile.TemporaryDirectory() as tmp:
        exercise(options.binary.resolve(), Path(tmp), options.samples)
