"""Resize the station and Multipane in real Unix PTYs. Only stdlib is needed."""

import fcntl
import os
import pty
import re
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
CLEAR = b"\x1b[2J"
ROW = re.compile(rb"\x1b\[(\d+);1H")
CSI = re.compile(rb"\x1b\[[0-?]*[ -/]*[@-~]")
LARGE = (72, 220)
SMALL = (22, 80)
BURST = [(44, 142), (40, 121), LARGE, SMALL] * 12
FINAL = (54, 176)


def repaint_size(frame, labels):
    # A clear must be followed by the entire screen in the *same* update.
    # Both layouts paint each row from column one. Their bottom border or
    # shortcut strip contains only single-cell text, even with colour enabled.
    paint = frame.rsplit(CLEAR, 1)[-1]
    rows = set(map(int, ROW.findall(paint)))
    height = max(rows, default=0)
    assert height and rows == set(range(1, height + 1)), ("incomplete repaint", rows)
    bottom = paint.split(f"\x1b[{height};1H".encode(), 1)[1]
    # An ECH run paints blanks without printing them. Its accompanying
    # cursor movement only advances through those same columns.
    erased = sum(map(int, re.findall(rb"\x1b\[(\d+)X", bottom)))
    size = height, len(CSI.sub(b"", bottom).decode()) + erased
    assert size in BURST or size == FINAL, ("unexpected repaint size", size)
    text = CSI.sub(b"", paint)
    assert all(label in text for label in labels), (size, labels, text[:200])
    return size


def exercise(binary, work, multipane):
    master, slave = pty.openpty()
    capture = bytearray()
    args = ["multipane", "--panes", "2"] if multipane else []
    labels = (b"MULTIPANE", b"Template") if multipane else (b"NITTREE", b"Agent Chat", b"CHANGES")
    repaints = []
    offset = 0

    def resize(size):
        fcntl.ioctl(slave, termios.TIOCSWINSZ, struct.pack("HHHH", *size, 0, 0))

    def drain(seconds):
        nonlocal offset
        end = time.monotonic() + seconds
        while time.monotonic() < end:
            if select.select([master], [], [], 0.005)[0]:
                capture.extend(os.read(master, 65536))
        # PTY reads can split an escape sequence or contain several frames.
        while (start := capture.find(BEGIN, offset)) != -1:
            stop = capture.find(END, start)
            if stop == -1:
                break
            if offset:
                assert CLEAR not in capture[offset:start], "clear outside synchronized update"
            frame = capture[start + len(BEGIN):stop]
            assert BEGIN not in frame, "nested synchronized updates"
            if not offset or CLEAR in frame:
                repaints.append((start, repaint_size(frame, labels)))
            offset = stop + len(END)

    def wait_for_repaint(size, since):
        deadline = time.monotonic() + 10
        while not repaints or repaints[-1][0] < since or repaints[-1][1] != size:
            assert app.poll() is None and time.monotonic() < deadline, (
                "missing full repaint", args, size, repaints[-3:], capture[-128:],
            )
            drain(0.02)

    def resize_and_wait(size):
        since = len(capture)
        resize(size)
        app.send_signal(signal.SIGWINCH)
        wait_for_repaint(size, since)

    resize(LARGE)
    env = dict(HOME=str(work), PATH="/usr/bin:/bin", SHELL="/bin/sh",
               TERM="xterm-256color", NIT_NO_VERSION_CHECK="1")
    try:
        with subprocess.Popen(
            [binary, "--agents", "local", *args], cwd=work, env=env,
            stdin=slave, stdout=slave, stderr=slave, start_new_session=True,
        ) as app:
            try:
                wait_for_repaint(LARGE, 0)
                resize_and_wait(SMALL)
                resize_and_wait(LARGE)

                # Force coalescing: the host can lose cells on shrink, yet
                # nit sees the same dimensions before and after SIGWINCH.
                app.send_signal(signal.SIGSTOP)
                _, status = os.waitpid(app.pid, os.WUNTRACED)
                assert os.WIFSTOPPED(status)
                drain(0.02)
                since = len(capture)
                for size in [SMALL, LARGE]:
                    resize(size)
                    app.send_signal(signal.SIGWINCH)
                app.send_signal(signal.SIGCONT)
                wait_for_repaint(LARGE, since)

                # Some hosts report no drawable rows or columns while
                # minimized. Keep the last image until the viewport returns.
                for hidden in [(0, 0), (0, 80), (22, 0)]:
                    resize(hidden)
                    app.send_signal(signal.SIGWINCH)
                    drain(0.08)
                resize_and_wait(LARGE)

                # Allow intermediate sizes to be skipped, then settle on
                # dimensions never used during the burst.
                for index, size in enumerate(BURST):
                    resize(size)
                    app.send_signal(signal.SIGWINCH)
                    drain(0.027 if index < len(BURST) // 2 else 0.003)
                resize_and_wait(FINAL)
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
    assert capture.rfind(BEGIN) < capture.index(b"\x1b[?1049l"), "draw after restoring shell"
    restored = capture.split(b"\x1b[?1049l", 1)[1]
    assert b"\x1b[3J" not in restored and b"\x1b[1;1H" not in restored
    assert b"\x1b[?7h" in frames[-1].split(END)[-1]
    assert repaints[-1][1] == FINAL, repaints[-3:]
    mode = "Multipane" if multipane else "Station"
    print(f"{mode}: {len(frames)} complete frames, {len(repaints)} repaints, wrap restored")


if __name__ == "__main__":
    for grid in (False, True):
        with tempfile.TemporaryDirectory() as tmp:
            exercise(Path(sys.argv[1]).resolve(), Path(tmp), grid)
