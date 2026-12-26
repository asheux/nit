"""Rapidly resize the station in a real Unix PTY and inspect frame boundaries."""

import fcntl
import os
import pty
import select
import signal
import struct
import subprocess
import sys
import tempfile
import termios
import time
from pathlib import Path

BEGIN = b"\x1b[?2026h"
END = b"\x1b[?2026l"


def exercise(binary, work):
    master, slave = pty.openpty()
    capture = bytearray()

    def resize(rows, cols):
        fcntl.ioctl(slave, termios.TIOCSWINSZ, struct.pack("HHHH", rows, cols, 0, 0))

    def drain(seconds):
        end = time.monotonic() + seconds
        while time.monotonic() < end:
            if select.select([master], [], [], 0.005)[0]:
                capture.extend(os.read(master, 65536))

    resize(72, 220)
    env = dict(os.environ, HOME=str(work), PATH="/usr/bin:/bin",
               TERM="xterm-256color", NIT_NO_VERSION_CHECK="1")
    try:
        with subprocess.Popen(
            [binary, "--agents", "local"], cwd=work, env=env,
            stdin=slave, stdout=slave, stderr=slave,
        ) as app:
            try:
                limit = time.monotonic() + 20
                while BEGIN not in capture or END not in capture:
                    assert app.poll() is None and time.monotonic() < limit, capture[-256:]
                    drain(0.03)
                for size in [(44, 142), (40, 121), (22, 80), (72, 220)] * 12:
                    resize(*size)
                    app.send_signal(signal.SIGWINCH)
                    drain(0.027)
                drain(0.6)
                app.send_signal(signal.SIGINT)
                limit = time.monotonic() + 8
                while app.poll() is None and time.monotonic() < limit:
                    drain(0.02)
                assert app.poll() == 130, app.poll()
                drain(0.05)
            finally:
                if app.poll() is None:
                    app.kill()
    finally:
        os.close(slave)
        os.close(master)
    assert capture.index(b"\x1b[?7l") < capture.index(BEGIN)
    frames = capture.split(BEGIN)[1:]
    assert len(frames) >= 4, len(frames)
    assert all(END in part for part in frames)
    assert b"\x1b[?7h" in frames[-1].split(END)[-1]
    print(f"48 resize events, {len(frames)} complete frames, wrap restored")


if __name__ == "__main__":
    with tempfile.TemporaryDirectory() as tmp:
        exercise(Path(sys.argv[1]).resolve(), Path(tmp))
