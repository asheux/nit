"""Exercise editor and Multipane startup in a disposable Unix terminal."""

import fcntl
import os
from pathlib import Path
import pty
import select
import shlex
import signal
import struct
import subprocess
import sys
import tempfile
import termios
import time


def interrupted_session(binary, workspace, env, marker, *args):
    master, slave = pty.openpty()
    try:
        fcntl.ioctl(slave, termios.TIOCSWINSZ, struct.pack("HHHH", 72, 247, 0, 0))
        with subprocess.Popen(
            [binary, *args], cwd=workspace, env=env, stdin=slave, stdout=slave, stderr=slave
        ) as editor:
            try:
                deadline = time.monotonic() + 20
                frame = bytearray()
                while b"READY" not in frame or b"Verify workspace" not in frame:
                    assert editor.poll() is None, "editor exited before becoming ready"
                    assert time.monotonic() < deadline, "verification pane was not ready"
                    if select.select([master], [], [], 0.05)[0]:
                        frame.extend(os.read(master, 65536))
                source = workspace / "code.c"
                source.write_text(source.read_text() + "\n")
                quiet_until = time.monotonic() + 1.0
                while time.monotonic() < quiet_until:
                    assert not marker.exists(), "launch or a manual save ran the checker"
                    if select.select([master], [], [], 0.05)[0]:
                        os.read(master, 65536)
                os.write(master, b":verification\rv")
                while not marker.exists():
                    assert editor.poll() is None, "editor exited before starting a checker"
                    assert time.monotonic() < deadline, "checker never started"
                    if select.select([master], [], [], 0.05)[0]:
                        os.read(master, 65536)
                pid, stage = marker.read_text().splitlines()
                assert Path(stage, "code.c").read_bytes() == (workspace / "code.c").read_bytes()
                editor.send_signal(signal.SIGINT)
                while editor.poll() is None:
                    assert time.monotonic() < deadline, "shutdown timed out"
                    if select.select([master], [], [], 0.05)[0]:
                        os.read(master, 65536)
                assert editor.returncode == 130, editor.returncode
                try:
                    os.kill(int(pid), 0)
                except ProcessLookupError:
                    pass
                else:
                    raise AssertionError("checker survived editor shutdown")
                assert not Path(stage).exists(), "staged proof files survived shutdown"
                marker.unlink()
            finally:
                if editor.poll() is None:
                    editor.kill()
    finally:
        os.close(slave)
        os.close(master)


def test_startup(binary, base):
    workspace = base / "workspace"
    workspace.mkdir()
    (workspace / "reserve.c").write_text("int main(void) { return 0; }")
    source = workspace / "code.c"
    source.write_text("int x;")
    marker = base / "checker"
    # Report the staged directory and wait long enough to interrupt a real child.
    stub = base / "cbmc"
    output = shlex.quote(str(marker))
    stub.write_text(
        f'#!/bin/sh\necho "$$" > {output}.tmp\npwd >> {output}.tmp\n'
        f'mv {output}.tmp {output}\nexec sleep 45\n'
    )
    stub.chmod(0o700)
    # Roster discovery reads Gemini's package catalog without invoking a CLI
    # that may interpret positional text as a paid prompt.
    provider_marker = base / "gemini-invoked"
    gemini = base / "gemini"
    gemini.write_text(f'#!/bin/sh\ntouch {shlex.quote(str(provider_marker))}\nexit 1\n')
    gemini.chmod(0o700)
    catalog = base / "node_modules/@google/gemini-cli-core/dist/src/config/models.js"
    catalog.parent.mkdir(parents=True)
    catalog.write_text("export const VALID_GEMINI_MODELS = new Set(['gemini-2.5-pro']);")
    env = dict(
        os.environ, HOME=str(base), CODEX_HOME=str(base / ".codex"), XDG_STATE_HOME=str(base / "state"),
        XDG_DATA_HOME=str(base / "data"), TMPDIR=str(base), TERM="xterm-256color",
        PATH=str(base) + os.pathsep + "/usr/bin:/bin", XDG_CACHE_HOME=str(base / "cache"), NIT_NO_VERSION_CHECK="1",
    )
    interrupted_session(
        binary, workspace, env, marker, "--agents", "local", "--remember-proof",
        "--require-proof", "reserve.c", "--proof-source", "code.c", ".",
    )
    assert not provider_marker.exists()
    source.write_text("int y;")
    interrupted_session(binary, workspace, env, marker)
    assert not provider_marker.exists()
    assert any(base.rglob("gemini_models.json")), "no local Gemini catalog"
    for message in ("Removed the remembered proof", "no remembered proof"):
        result = subprocess.run(
            [binary, "--forget-proof"], cwd=workspace, env=env, timeout=10,
            check=True, text=True, stdout=subprocess.PIPE,
        )
        assert message in result.stdout, result.stdout
        assert not marker.exists()


def test_multipane(binary, base):
    caller, workspace = base / "caller", base / "project B"
    caller.mkdir()
    workspace.mkdir()
    (caller / "afile").touch()
    env = dict(
        HOME=str(base), PATH="/usr/bin:/bin", SHELL="/bin/sh", PS1="MP-READY> ",
        XDG_STATE_HOME=str(base / "state"), XDG_DATA_HOME=str(base / "data"),
        TMPDIR=str(base), TERM="xterm-256color", NIT_NO_VERSION_CHECK="1",
    )
    marker = base / "runs"
    args = [binary, "--agents", "local"]
    command = ["--panes", "1", "--terminal-command", "pwd -P >> " + shlex.quote(str(marker))]
    for paths, reason in [
        (["multipane", "--cwd", "afile"], "existing directory"),
        ([workspace, "multipane", "--cwd", "."], "either PATH"),
    ]:
        result = subprocess.run(
            [*args, *paths, *command], cwd=caller, env=env, timeout=20,
            text=True, capture_output=True,
        )
        assert result.returncode != 0 and reason in result.stderr, result.stderr
        assert not marker.exists()

    master, slave = pty.openpty()
    try:
        fcntl.ioctl(slave, termios.TIOCSWINSZ, struct.pack("HHHH", 35, 118, 0, 0))
        with subprocess.Popen(
            [*args, workspace, "multipane", *command], cwd=caller, env=env,
            stdin=slave, stdout=slave, stderr=slave,
        ) as editor:
            def wait_for(token):
                deadline = time.monotonic() + 20
                frame = bytearray()
                while token not in frame:
                    assert editor.poll() is None, "Multipane exited unexpectedly"
                    assert time.monotonic() < deadline, f"missing {token!r} in {frame[-500:]!r}"
                    if select.select([master], [], [], 0.05)[0]:
                        frame.extend(os.read(master, 65536))

            try:
                wait_for(b"Template")  # The picker returns after the command exits.
                assert marker.read_text().splitlines() == [str(workspace)]
                os.write(master, b"\x1b[<0;18;2M\x1b[<0;18;2m")  # Click TERM.
                wait_for(b"MP-READY")
                # Split the token so the PTY's input echo cannot satisfy the check.
                os.write(master, b"pwd -P > reopened && echo shell-''ok\r")
                wait_for(b"shell-ok")
                assert (workspace / "reopened").read_text().strip() == str(workspace)
                assert marker.read_text().splitlines() == [str(workspace)]
                os.write(master, b"\x11")
                assert editor.wait(timeout=10) == 0
            finally:
                if editor.poll() is None:
                    editor.kill()
    finally:
        os.close(slave)
        os.close(master)


if __name__ == "__main__":
    with tempfile.TemporaryDirectory() as tmp:
        test_startup(Path(sys.argv[1]).resolve(), Path(tmp).resolve())
    with tempfile.TemporaryDirectory() as tmp:
        test_multipane(Path(sys.argv[1]).resolve(), Path(tmp).resolve())
