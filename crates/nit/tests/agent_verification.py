"""Run a real Nit terminal against a local Codex exec fixture on Unix.

Requires Python 3.9+ and pyte 0.8.2. From the repository root run
python3 crates/nit/tests/agent_verification.py target/debug/nit --cbmc "$(command -v cbmc)"
"""

import argparse
import fcntl
import json
import os
import pty
import select
import shlex
import struct
import subprocess
import tempfile
import termios
import time
from pathlib import Path

import pyte

COLS, ROWS = 247, 72


# The isolated Codex fixture. Never evaluate the prompt or invoke
# project code. A command_execution mentioning a source is not a write.
CODEX = r'''#!/bin/sh
set -eu
[ "$(pwd -P)" = "$FIXTURE_ROOT" ] || exit 2
case " $* " in
    *" help mcp-server "*) echo probed >> "$HOME/probes"; exit 2 ;;
    *" exec "*) ;;
    *) echo "codex-cli 0.100.0"; exit 0 ;;
esac
prompt=$(/bin/cat)
echo '{"type":"thread.started","thread_id":"local-session"}'
case "$prompt" in
    *RejectedModel*)
        echo rejected >> "$HOME/turns"
        echo '{"type":"error","error":{"code":"model_not_found","message":"sensitive response"}}'
        echo '{"type":"turn.failed","error":{"code":"model_not_found","message":"sensitive response"}}'
        exit 1 ;;
    *BreakEdge*) turn=broken; path=edge.c; test="pos > 0" ;;
    *RepairEdge*) turn=fixed; path=edge.c; test="pos % WIDTH > 0" ;;
    *HeaderEdit*) turn=header; path=edge.h; echo '#define WIDTH 5' > edge.h ;;
    *RepairMixed*) turn=resume; upper=5; kind=update; next=done ;;
    *StallMixed*) turn=stall; upper=4; kind=update; next=ready ;;
    *RepairGuard*) turn=repair; upper=3; kind=update ;;
    *ReadOnly*) turn=read ;;
    *CreateGuard*) turn=create; upper=0; kind=add ;;
    *) echo unexpected >> "$HOME/turns"; exit 1 ;;
esac
echo "$turn" >> "$HOME/turns"
if [ "$turn" = read ]; then
    echo '{"type":"item.completed","item":{"type":"command_execution","status":"completed","path":"other.js"}}'
elif [ -n "${path:-}" ]; then
    if [ "$path" = edge.c ]; then
        printf '#include "edge.h"\nint west(int pos) { return %s ? pos - 1 : -1; }\n' "$test" > edge.c
    fi
    for copy in 1 2; do
        printf '{"type":"item.completed","item":{"type":"file_change","status":"completed","changes":[{"path":"%s","kind":"update"}]}}\n' "$path"
    done
else
    if [ -n "${next:-}" ]; then
        /bin/cat > queue.nit-model.json <<EOF
{"version":1,"initial":"ready","states":["ready","done","lost"],"events":["step"],
 "forbidden":["lost"],"must_reach":"done","transitions":[
 {"from":"ready","event":"step","to":"$next"},
 {"from":"lost","event":"step","to":"lost"},
 {"from":"done","event":"step","to":"done"}]}
EOF
        echo '{"type":"item.completed","item":{"type":"file_change","status":"completed","changes":[{"path":"queue.nit-model.json","kind":"update"}]}}'
    fi
    /bin/cat > change.py <<EOF
open('executed', 'w').close()
def check(x):
    if x > 0 and x < $upper:
        return True
    return False
EOF
    for copy in 1 2; do
        printf '{"type":"item.completed","item":{"type":"file_change","status":"completed","changes":[{"path":"change.py","kind":"%s"}]}}\n' "$kind"
    done
fi
printf '{"type":"item.completed","item":{"type":"agent_message","text":"Fixture %s complete"}}\n' "$turn"
echo '{"type":"turn.completed","usage":{"input_tokens":4,"output_tokens":7}}'
'''


class Terminal:
    def __init__(self, master, editor):
        self.master = master
        self.editor = editor
        self.screen = pyte.Screen(COLS, ROWS)
        self.stream = pyte.ByteStream(self.screen)

    def send(self, keys):
        os.write(self.master, keys.encode("ascii"))

    def pump(self):
        if select.select([self.master], [], [], 0.05)[0]:
            self.stream.feed(os.read(self.master, 65536))

    def wait(self, *expected, steady=0, turns=0):
        """Wait for a complete displayed result, never stale bytes from past frames."""
        deadline = time.monotonic() + 20
        since = None
        while time.monotonic() < deadline and self.editor.poll() is None:
            self.pump()
            frame = "\n".join(self.screen.display)
            if frame.count("↳ Completed") >= turns and all(part in frame for part in expected):
                if since is None:
                    since = time.monotonic()
                if time.monotonic() - since >= steady:
                    return
            else:
                since = None
        screen = "\n".join(
            " ".join(line.split()) for line in self.screen.display if any(c.isalpha() for c in line)
        )
        raise AssertionError(f"Missing stable frame after {turns} turns {expected!r}\n{screen}")

    def quit(self):
        self.send("\x11")  # Ctrl+Q
        deadline = time.monotonic() + 10
        while self.editor.poll() is None and time.monotonic() < deadline:
            self.pump()
        if self.editor.poll() != 0:
            raise AssertionError(f"Nit did not exit cleanly ({self.editor.returncode})")


def exercise(terminal, workspace, home):
    terminal.wait("READY", "Workspace · on demand", steady=0.6)
    assert not (home / "turns").exists()
    print("Startup stayed idle.")

    terminal.send("CreateGuard\r")
    first = ("CONSTANT IF", "Run 1 ", "Reported by gpt-fixture", "1 file scanned", "change.py:3")
    terminal.wait(*first, "Always false for integer x", turns=1)
    assert "x < 0" in (workspace / "change.py").read_text()
    print("Run 1 found the impossible Python guard. Duplicate events selected one file.")

    terminal.send("ReadOnly\r")
    terminal.wait("ReadOnly", *first, turns=2, steady=1)
    print("Read-only turn completed with run 1 unchanged.")

    terminal.send("RepairGuard\r")
    terminal.wait(
        "BOTH OUTCOMES", "Run 2 ", "Reported by gpt-fixture", "1 file scanned",
        "change.py:3", "→ true", "→ false", turns=3,
    )
    assert "x < 3" in (workspace / "change.py").read_text()
    print("Run 2 verified both outcomes for the repaired guard.")

    # Both turns pass the Python guard. A separate progress failure must
    # still take priority in the live overview until that model is fixed.
    terminal.send("StallMixed\r")
    terminal.wait(
        "REVIEW MODELS", "Run 3 ", "2 files scanned", "1 model · 0 passed",
        "queue.nit-model.json", "Both outcomes possible", turns=4, steady=0.3,
    )
    terminal.send("RepairMixed\r")
    terminal.wait("BOTH OUTCOMES", "Run 4 ", "2 files scanned", "1 model · 1 passed", turns=5)
    print("A failing model stayed visible alongside a passing guard until repair.")

    terminal.send("RejectedModel\r")
    terminal.wait("↳ Failed · model unavailable for this account", "Run 4 ", steady=0.5)
    frame = "\n".join(terminal.screen.display)
    assert frame.count("↳ Failed") == 1
    assert "sensitive response" not in frame
    print("Structured provider rejection was explained without echoing the response.")

    terminal.send(":verification\rv")
    terminal.wait(
        "CONSTANT IF", "Run 5 ", "Workspace", "4 files scanned",
        "3 conditions in 3 files", "other.js:1",
    )
    assert (home / "turns").read_text().splitlines() == [
        "create", "read", "repair", "stall", "resume", "rejected",
    ]
    assert not (workspace / "executed").exists()
    print("Manual v scanned Python, JavaScript and Go and found the unrelated JavaScript guard.")
    terminal.quit()


def prepare_proof(workspace, checker, cbmc):
    # A one-dimensional check misses a row wrap. Specify the required
    # behavior on every row of this small grid, including the left edge.
    (workspace / "edge.h").write_text("#define WIDTH 4\n")
    (workspace / "edge.c").write_text(
        '#include "edge.h"\nint west(int pos) { return pos % WIDTH ? pos - 1 : -1; }\n'
    )
    (workspace / "proof.c").write_text(
        '#include "edge.h"\n#include <assert.h>\n'
        'int west(int);\nunsigned char nondet_position(void);\n'
        'int main(void) { int pos = nondet_position() % (WIDTH * 3);\n'
        '  int dst = west(pos);\n'
        '  assert(pos % WIDTH == 0 ? dst == -1 : dst == pos - 1);\n'
        '  return 0; }\n'
    )
    # Count each proof independently of CBMC's extra reachability pass.
    # Expose the system preprocessor only to CBMC.
    checker.write_text(
        '#!/bin/sh\nset -eu\ncase " $* " in *" --cover "*) ;; '
        '*) echo proof >> "$HOME/proofs" ;; esac\n'
        f'PATH=/usr/bin:/bin exec {shlex.quote(str(cbmc))} "$@"\n'
    )
    checker.chmod(0o700)
    return ["--require-proof", "proof.c", "--proof-source", "edge.c", "--proof-source", "edge.h"]


def exercise_proof(terminal, home):
    log = home / "proofs"
    terminal.wait("READY", steady=0.6)
    assert not log.exists()
    cases = [
        ("BreakEdge", "PROOF FAILED", 1),
        ("RepairEdge", "PROOF PASSED", 2),
        ("ReadOnly", "PROOF PASSED", 2),
        ("CreateGuard", "CONSTANT IF", 2),
        ("HeaderEdit", "PROOF PASSED", 3),
    ]
    for turns, (prompt, result, checks) in enumerate(cases, 1):
        terminal.send(prompt + "\r")
        terminal.wait(result, "1 file scanned", turns=turns, steady=0.5)
        assert log.read_text().splitlines() == ["proof"] * checks, prompt
        print(f"{prompt} produced {result}. Total proof runs {checks}.")
    terminal.send(":verification\rv")
    terminal.wait("PROOF PASSED", "Workspace", "6 files scanned", steady=0.5)
    assert log.read_text().splitlines() == ["proof"] * 4
    assert not (home.parent / "workspace" / "executed").exists()
    terminal.quit()


def run(binary, base, cbmc=None, *, fallback=False):
    workspace, home = base / "workspace", base / "home"
    for directory in ("workspace", "home", "codex-home", "bin", "tmp", "cache", "config", "state", "data"):
        (base / directory).mkdir(parents=True)
    # This unrelated failure would prevent BOTH OUTCOMES on a workspace-wide scan.
    (workspace / "other.js").write_text("function f(y) { if (y > 2 && y < 2) return; }\n")
    (workspace / "other.go").write_text("package demo\nfunc f(z int) { if z > 0 && z < 5 {} }\n")
    model = dict(
        slug="gpt-fixture", display_name="Fixture Writer", visibility="list", context_window=8192,
    )
    (base / "codex-home/models_cache.json").write_text(json.dumps({"models": [model]}))
    # Some graphical terminals omit ~/.local/bin. Auto must probe and run
    # the same executable that the roster discovered there.
    fixture = home / ".local/bin/codex" if fallback else base / "bin/codex"
    fixture.parent.mkdir(parents=True, exist_ok=True)
    fixture.write_text(CODEX)
    fixture.chmod(0o700)
    # No inherited credentials, executable search path, Git settings or user profiles.
    env = dict(
        HOME=str(home), CODEX_HOME=str(base / "codex-home"), PATH=str(base / "bin"), TMPDIR=str(base / "tmp"),
        FIXTURE_ROOT=str(workspace),
        XDG_CONFIG_HOME=str(base / "config"), XDG_CACHE_HOME=str(base / "cache"),
        XDG_DATA_HOME=str(base / "data"), XDG_STATE_HOME=str(base / "state"),
        TERM="xterm-256color", LANG="en_US.UTF-8", COLORTERM="truecolor",
        NIT_NO_VERSION_CHECK="1", NIT_AUTO_SWARM="0", NIT_BUILTIN_KANI="0",
    )
    master, slave = pty.openpty()
    try:
        fcntl.ioctl(slave, termios.TIOCSWINSZ, struct.pack("HHHH", ROWS, COLS, 0, 0))
        proof = prepare_proof(workspace, base / "bin/cbmc", cbmc) if cbmc else []
        mode = "auto" if fallback else "exec"
        cmd = [binary, "--agents", "codex", "--codex-runtime", mode, *proof, str(workspace)]
        with subprocess.Popen(
            cmd, cwd=workspace, env=env, start_new_session=True, stdin=slave, stdout=slave, stderr=slave
        ) as editor:
            try:
                terminal = Terminal(master, editor)
                if fallback:
                    terminal.wait("READY", steady=0.5)
                    terminal.send("CreateGuard\r")
                    terminal.wait("CONSTANT IF", "Reported by gpt-fixture", "change.py:3", turns=1)
                    assert (home / "probes").read_text().splitlines() == ["probed"]
                    assert (home / "turns").read_text().splitlines() == ["create"]
                    print("Auto probed and launched Codex from outside PATH.")
                    terminal.quit()
                elif cbmc:
                    exercise_proof(terminal, home)
                else:
                    exercise(terminal, workspace, home)
            finally:
                if editor.poll() is None:
                    editor.kill()
    finally:
        os.close(slave)
        os.close(master)


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("binary", type=Path)
    parser.add_argument("--cbmc", type=Path, help="also run the grid boundary proof with this trusted CBMC")
    args = parser.parse_args()
    nit = args.binary.resolve(strict=True)
    with tempfile.TemporaryDirectory() as temp:
        run(nit, Path(temp).resolve())
    with tempfile.TemporaryDirectory() as temp:
        run(nit, Path(temp).resolve(), fallback=True)
    if args.cbmc:
        with tempfile.TemporaryDirectory() as temp:
            run(nit, Path(temp).resolve(), args.cbmc.resolve(strict=True))
