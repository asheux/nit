"""Resize the station and Multipane in real Unix PTYs. Only stdlib is needed."""

import argparse
import fcntl
import math
import os
import pty
import re
import select
import signal
import statistics
import struct
import subprocess
import tempfile
import termios
import time
from pathlib import Path

BEGIN = b"\x1b[?2026h"
END = b"\x1b[?2026l"
# ED 2 and ED 0 at home can append the current frame to iTerm2's history.
CLEAR = b"\x1b[2;2H\x1b[1J\x1b[J\x1b[1;1H"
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


def exercise(binary, work, multipane, samples=0, *, disconnect=False):
    master, slave = pty.openpty()
    capture = bytearray()
    args = ["multipane", "--panes", "2"] if multipane else []
    labels = (b"MULTIPANE", b"Template") if multipane else (b"NITTREE", b"Agent Chat", b"CHANGES")
    repaints = []
    timings = []
    offset = 0

    def resize(size):
        fcntl.ioctl(slave, termios.TIOCSWINSZ, struct.pack("HHHH", *size, 0, 0))

    def drain(seconds, stop_at_frame=False):
        nonlocal offset
        end = time.monotonic() + seconds
        received = None
        while time.monotonic() < end:
            if select.select([master], [], [], 0.005)[0]:
                previous = len(capture)
                capture.extend(os.read(master, 65536))
                received = time.monotonic()
                if stop_at_frame and capture.find(END, max(0, previous - len(END) + 1)) >= 0:
                    break
        # PTY reads can split an escape sequence or contain several frames.
        while (start := capture.find(BEGIN, offset)) != -1:
            stop = capture.find(END, start)
            if stop == -1:
                break
            assert CLEAR not in capture[offset:start], "clear outside synchronized update"
            frame = capture[start + len(BEGIN):stop]
            assert BEGIN not in frame, "nested synchronized updates"
            if not offset or CLEAR in frame:
                repaints.append((start, repaint_size(frame, labels)))
            offset = stop + len(END)
        return received

    def wait_for_repaint(size, since):
        deadline = time.monotonic() + 10
        received = None
        while not repaints or repaints[-1][0] < since or repaints[-1][1] != size:
            assert app.poll() is None and time.monotonic() < deadline, (
                "missing full repaint", args, size, repaints[-3:], capture[-128:],
            )
            received = drain(0.02, stop_at_frame=True)
        return received

    def resize_and_wait(size):
        since = len(capture)
        start = time.monotonic()
        resize(size)
        app.send_signal(signal.SIGWINCH)
        return (wait_for_repaint(size, since) - start) * 1000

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
                if disconnect:
                    # start_new_session leaves this child without a controlling
                    # TTY. Closing the master can cause EOF without SIGHUP.
                    if not multipane:
                        os.write(master, b"\x10")
                        deadline = time.monotonic() + 5
                        while b"Project search" not in capture:
                            assert time.monotonic() < deadline, "search did not open"
                            drain(0.02)
                    drain(0.1)
                    os.close(master)
                    master = None
                    # A pending frame may report an I/O error on the way out.
                    assert app.wait(timeout=5) in (0, 1, 130), app.returncode
                    print("Multipane" if multipane else "Station", "exited on PTY disconnect")
                    return
                resize_and_wait(SMALL)
                resize_and_wait(LARGE)

                # Vary the intervals so isolated resizes sample different
                # points in the frame cycle. No timing threshold in CI.
                if samples:
                    drain(0.32)
                    for i in range(-4, samples):
                        drain((0.070, 0.084, 0.063, 0.095, 0.089)[i % 5])
                        elapsed = resize_and_wait((BURST[0], LARGE)[i % 2])
                        if i >= 0:
                            timings.append(elapsed)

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
        if master is not None:
            os.close(master)
    assert capture.index(b"\x1b[?7l") < capture.index(BEGIN)
    frames = capture.split(BEGIN)[1:]
    assert len(frames) >= 4, len(frames)
    assert all(END in part for part in frames)
    assert capture.count(b"\x1b[>15u") == capture.count(b"\x1b[<1u") == 1
    assert capture.index(b"\x1b[<1u") < capture.index(b"\x1b[?1049l")
    assert capture.rfind(BEGIN) < capture.index(b"\x1b[?1049l"), "draw after restoring shell"
    assert b"\x1b[2J" not in capture and b"\x1b[3J" not in capture, "history-affecting erase"
    assert capture.count(b"\x1b[J") == capture.count(CLEAR), "unpaired display erase"
    assert CLEAR not in capture[offset:], "clear during terminal teardown"
    restored = capture.split(b"\x1b[?1049l", 1)[1]
    assert b"\x1b[1;1H" not in restored
    assert b"\x1b[?7h" in frames[-1].split(END)[-1]
    assert repaints[-1][1] == FINAL, repaints[-3:]
    mode = "Multipane" if multipane else "Station"
    print(f"{mode}: {len(frames)} complete frames, {len(repaints)} repaints, wrap restored")
    if timings:
        p95 = sorted(timings)[math.ceil(0.95 * len(timings)) - 1]
        print(f"{mode} resize to PTY ({samples} samples): median {statistics.median(timings):.2f} ms, p95 {p95:.2f} ms")


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("binary", type=Path)
    parser.add_argument("--samples", type=int, default=0, help="also time this many resizes per layout")
    options = parser.parse_args()
    for grid in (False, True):
        with tempfile.TemporaryDirectory() as tmp:
            exercise(options.binary.resolve(), Path(tmp), grid, options.samples)
        with tempfile.TemporaryDirectory() as tmp:
            exercise(options.binary.resolve(), Path(tmp), grid, disconnect=True)
