"""Check clean, saved and discarded exits and Multipane in a real Unix PTY."""

import fcntl
import os
import pty
import select
import struct
import subprocess
import sys
import tempfile
import termios
import time
from pathlib import Path

from terminal_resize import CLEAR, CSI, END

CTRL_Q = b"\x11"
PUSH = b"\x1b[>15u"
POP = b"\x1b[<1u"
LEAVE = b"\x1b[?1049l"


def exercise(binary, work, keys, answer=None, *, multipane=False, search=False):
    draft = work / "draft.txt"
    draft.write_bytes(b"keep this\n")
    args = ["multipane", "--panes", "2"] if multipane else [draft]
    label = "Multipane " if multipane else ""
    if search:
        label += "Project search "
    label += "Ctrl+Q" if keys == CTRL_Q else keys.decode().strip()
    if answer:
        label += f" cancel, then {answer.decode()}"
    env = dict(HOME=str(work), PATH="/usr/bin:/bin", SHELL="/bin/sh",
               TERM="xterm-256color", TERM_PROGRAM="iTerm.app",
               TERM_PROGRAM_VERSION="3.6.1", NIT_NO_VERSION_CHECK="1")
    master, slave = pty.openpty()
    capture = bytearray()

    def drain():
        data = bytearray()
        while select.select([master], [], [], 0)[0]:
            data.extend(os.read(master, 65536))
        return data

    def shell_probe():
        # Have a shell read exactly one line. Never execute stray terminal input.
        os.write(master, b"echo ready\n")
        subprocess.run(
            ["/bin/sh", "-c", 'IFS= read -r cmd && [ "$cmd" = "echo ready" ] && echo ready'],
            stdin=slave, stdout=slave, stderr=slave, cwd=work, env=env, timeout=5, check=True,
        )
        assert drain().replace(b"\r\n", b"\n") == b"echo ready\nready\n", label

    def wait_for(marker, key=b""):
        start = len(capture)
        if key:
            os.write(master, key)
        deadline = time.monotonic() + 10
        while time.monotonic() < deadline:
            if select.select([master], [], [], 0.1)[0]:
                capture.extend(os.read(master, 65536))
                data = capture[start:]
                if marker in data or marker in CSI.sub(b"", data):
                    return data
            else:
                assert app.poll() is None, ("editor exited", app.returncode)
        raise AssertionError(f"{label} missing {marker!r} after {key!r}")

    try:
        original = termios.tcgetattr(slave)
        fcntl.ioctl(slave, termios.TIOCSWINSZ, struct.pack("HHHH", 45, 165, 0, 0))
        shell_probe()
        with subprocess.Popen(
            [binary, "--agents", "local", *args], cwd=work, env=env,
            stdin=slave, stdout=slave, stderr=slave, start_new_session=True,
        ) as app:
            try:
                initial = wait_for(END)
                assert PUSH in initial
                if multipane:
                    assert b"MULTIPANE" in initial
                if answer or keys == b":wq\r":
                    wait_for(b"INSERT", b"ix")
                    wait_for(b"NORMAL", b"\x1b")
                if search:
                    wait_for(b"Project search", b"\x10")
                if answer:
                    for cancel in (True, False):
                        warning = wait_for(b"Quit without saving?", keys)
                        # A terminal in event mode at key-down can deliver
                        # CSI 121;1:3u to the shell when the user lifts Y.
                        assert POP in warning and warning.index(POP) < warning.index(b"Quit")
                        if cancel:
                            assert PUSH in wait_for(b"\x1b[?25h", b"n")
                wait_for(LEAVE, answer or keys)
                assert app.wait(timeout=5) == 0
            finally:
                if app.poll() is None:
                    app.kill()
        capture.extend(drain())
        assert capture.count(PUSH) == capture.count(POP) == (2 if answer else 1)
        assert capture.count(LEAVE) == 1 and capture.endswith(LEAVE)
        assert b"\x1b[2J" not in capture and b"\x1b[3J" not in capture
        assert capture.count(b"\x1b[J") == capture.count(CLEAR)
        assert termios.tcgetattr(slave) == original
        assert draft.read_bytes() == (b"xkeep this\n" if keys == b":wq\r" else b"keep this\n")
        shell_probe()
        print(f"{label}: clean terminal handoff")
    finally:
        os.close(slave)
        os.close(master)


if __name__ == "__main__":
    def check(keys, answer=None, *, multipane=False, search=False):
        with tempfile.TemporaryDirectory() as tmp:
            exercise(Path(sys.argv[1]).resolve(), Path(tmp), keys, answer, multipane=multipane, search=search)

    check(CTRL_Q)
    check(b":q\r")
    check(b":wq\r")
    check(CTRL_Q, multipane=True)
    check(CTRL_Q, b"y", search=True)
    check(CTRL_Q, b"y")
    check(CTRL_Q, b"Y")
    check(b":q\r", b"Y")
