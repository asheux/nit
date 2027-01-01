"""Run a real Nit terminal against local Codex and Claude fixtures on Unix.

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


# Only the final reply is sent to Nit. No tool event, path or write hint.
CLAUDE_PROBE = r'''#!/bin/sh
set -eu
case " $* " in
    *" --bare "*|*" --help "*)
        # Discovery has a separate HOME. Gate both probes beside the executable
        # so a slow first frame can use the CLI fallback after --bare times out.
        while [ -f "$0.hold" ]; do /bin/sleep 0.02; done
        if [ "$1" = "--help" ]; then echo "--model sonnet"; exit 0; fi
        echo '{"type":"control_response","response":{"request_id":"nit-catalog","subtype":"success","response":{"models":[{"value":"sonnet"}]}}}'
        exit 0 ;;
    *" -p "*) ;;
    *) exit 2 ;;
esac
'''
CLAUDE = CLAUDE_PROBE + r'''
[ "$(pwd -P)" = "$FIXTURE_ROOT" ] || exit 2
case " $* " in
    *" --input-format stream-json "*) IFS= read -r prompt ;;
    *) prompt=$(/bin/cat) ;;
esac
case "$prompt" in *SilentEdge*) ;; *) exit 2 ;; esac
echo claude >> "$HOME/turns"
printf '#include "edge.h"\nint west(int pos) { return pos > 0 ? pos - 1 : -1; }\n' > edge.c
echo '{"type":"result","subtype":"success","is_error":false,"result":"All checks passed."}'
'''


# The isolated Codex fixture. Never evaluate the prompt or invoke
# project code. A command_execution mentioning a source is not a write.
CODEX = r'''#!/bin/sh
set -eu
[ "$(pwd -P)" = "$FIXTURE_ROOT" ] || exit 2
case " $* " in
    *" help mcp-server "*)
        echo probed >> "$HOME/probes"
        # Replace the probe so killing it leaves no sleeping subprocess.
        if [ -f "$HOME/stall-probe" ]; then exec /bin/sleep 60; fi
        exit 2 ;;
    *" mcp-server "*) echo started >> "$HOME/mcp-starts"; exit 1 ;;
    *" exec "*) ;;
    *) echo "codex-cli 0.100.0"; exit 0 ;;
esac
prompt=$(/bin/cat)
echo '{"type":"thread.started","thread_id":"local-session"}'
case "$prompt" in
    *"@single "*) echo leaked-prefix >> "$HOME/turns"; exit 1 ;;
    *"SWARM SYNTHESIZER"*"Private worker notes"*) turn=summary ;;
    *"SWARM PLANNER"*) turn=plan ;;
    *"SWARM TASK:"*) turn=worker ;;
    *InspectBoth*) turn=inspect ;;
    *CompareBoth*) turn=compare ;;
    *ClaimProof*) turn=claim ;;
    *RejectedModel*)
        echo rejected >> "$HOME/turns"
        echo '{"type":"error","error":{"code":"model_not_found","message":"sensitive response"}}'
        echo '{"type":"turn.failed","error":{"code":"model_not_found","message":"sensitive response"}}'
        exit 1 ;;
    *ShellEdge*) turn=shell ;;
    *RemoveEdge*) turn=removed ;;
    *SwapHarness*) turn=swapped ;;
    *BreakEdge*) turn=broken; path=edge.c; test="pos > 0" ;;
    *RepairEdge*) turn=fixed; path=edge.c; test="pos % WIDTH > 0" ;;
    *HeaderEdit*) turn=header; path=edge.h; echo '#define WIDTH 5' > edge.h ;;
    *RepairMixed*) turn=resume; upper=5; kind=update; next=done ;;
    *StallMixed*) turn=stall; upper=4; kind=update; next=ready ;;
    *RepairGuard*) turn=repair; upper=3; kind=update ;;
    *AfterStop*) turn=recovered ;;
    *ReadOnly*) turn=read ;;
    *CreateGuard*) turn=create; upper=0; kind=add ;;
    *) echo unexpected >> "$HOME/turns"; exit 1 ;;
esac
echo "$turn" >> "$HOME/turns"
reply="Fixture $turn complete"
if [ "$turn" = plan ]; then
    case "$prompt" in
        *"Which file should I inspect?"*)
            case "$prompt" in *"The guard always fails."*) ;; *) exit 2 ;; esac ;;
    esac
    # Clone ids vary between missions.
    workers=${prompt#*Only assign tasks to these agent ids:}
    workers=${workers#*  - }
    worker=${workers%%[[:space:]]*}
    inspector=$worker
    if [ -f "$HOME/hold-inspect" ]; then
        # The second clone proposes first, then writes alongside the first clone.
        workers=${workers#*  - }
        inspector=${workers%%[[:space:]]*}
    fi
    reply='Private planner notes\n```json\n{\"version\":2,\"template\":\"parallel\",\"tasks\":['
    reply="$reply"'{\"id\":\"inspect\",\"agent_id\":\"'"$inspector"'\",'
    reply="$reply"'\"role\":\"propose\",\"title\":\"Inspect\",\"prompt\":\"Check the guard\",\"writes\":false}'
    if [ -f "$HOME/hold-inspect" ]; then
        reply="$reply"',{\"id\":\"integrate-simulation\",\"agent_id\":\"'"$worker"'\",'
        reply="$reply"'\"role\":\"integrate\",\"title\":\"Simulation\",\"prompt\":\"Write simulation.c\",\"writes\":true,\"deps\":[\"inspect\"]}'
        reply="$reply"',{\"id\":\"integrate-terminal\",\"agent_id\":\"'"$inspector"'\",'
        reply="$reply"'\"role\":\"integrate\",\"title\":\"Terminal\",\"prompt\":\"Write terminal.c\",\"writes\":true,\"deps\":[\"inspect\"]}'
    fi
    reply="$reply"']}\n```'
elif [ "$turn" = worker ]; then
    case "$prompt" in
        *"SWARM TASK: Inspect (inspect)"*)
            [ -f "$HOME/hold-inspect" ] && echo '{"type":"item.completed","item":{"type":"agent_message","phase":"commentary","text":"Checking prerequisites."}}'
            while [ -f "$HOME/hold-inspect" ]; do /bin/sleep 0.05; done ;;
        *"SWARM TASK: Simulation (integrate-simulation)"*) printf '%s' "$prompt" > "$HOME/simulation" ;;
        *"SWARM TASK: Terminal (integrate-terminal)"*) printf '%s' "$prompt" > "$HOME/terminal" ;;
    esac
    reply='Private worker notes: y cannot be both above and below 2.\n<SWARM_TASK_COMPLETE>'
elif [ "$turn" = summary ]; then
    while [ -f "$HOME/hold-summary" ]; do /bin/sleep 0.05; done
    case "$prompt" in
        *"Which file should I inspect?"*) reply='Start with other.js.' ;;
        *) reply='The guard always fails.\n\n- No files changed.' ;;
    esac
elif [ "$turn" = inspect ] || [ "$turn" = compare ]; then
    case " $* " in
        *" -m gpt-echo "*) reply="Echo checked $turn." ;;
        *" -m gpt-fixture "*) reply="Writer checked $turn." ;;
        *) exit 2 ;;
    esac
elif [ "$turn" = recovered ]; then
    reply="Ready for the next request."
elif [ "$turn" = claim ]; then
    reply="nit verify --model invented.nit-model.json passed."
elif [ "$turn" = shell ] || [ "$turn" = removed ] || [ "$turn" = swapped ]; then
    case "$turn" in
        shell) printf '#include "edge.h"\nint west(int pos) { return pos > 0 ? pos - 1 : -1; }\n' > edge.c ;;
        removed) /bin/rm edge.c ;;
        swapped) echo 'int main(void) { return 0; }' > proof.c ;;
    esac
    echo '{"type":"item.completed","item":{"type":"command_execution","status":"completed"}}'
elif [ "$turn" = read ]; then
    echo '{"type":"turn.started"}'
    while [ -f "$HOME/hold-read" ]; do /bin/sleep 0.05; done
    echo '{"type":"item.completed","item":{"type":"command_execution","status":"completed","path":"other.js"}}'
    reply='Fixture read complete\n\n- Inspected `other.js` without edits.\n\n```js\nconst unchanged = true;\n```'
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
printf '{"type":"item.completed","item":{"type":"agent_message","text":"%s"}}\n' "$reply"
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

    def click(self, label, *, row_contains=""):
        # Resolve the actual painted button instead of hard-coding a screen position.
        self.wait(label)
        for y, line in enumerate(self.screen.display, 1):
            if label in line and row_contains in line:
                x = line.index(label) + 1 + len(label) // 2
                self.send(f"\x1b[<0;{x};{y}M\x1b[<0;{x};{y}m")
                return
        raise AssertionError(f"Missing button {label!r}")

    def pump(self):
        if select.select([self.master], [], [], 0.05)[0]:
            self.stream.feed(os.read(self.master, 65536))

    def wait(self, *expected, steady=0, chat=(), tree=()):
        """Wait for a complete displayed result, never stale bytes from past frames."""
        deadline = time.monotonic() + 20
        since = None
        while time.monotonic() < deadline and self.editor.poll() is None:
            self.pump()
            rows = self.screen.display
            frame = "\n".join(rows)
            # Check replies in the center pane, not an Agent Ops or Changes preview.
            heading = next((row for row in rows if "Agent Chat" in row), "")
            left = heading.find("Agent Chat")
            right = heading.find("┌", left)
            thread = "\n".join(row[left:right] for row in rows) if 0 <= left < right else ""
            listing = ""
            if tree:
                top = next((i for i, row in enumerate(rows) if "NITTREE" in row), -1)
                if top >= 0:
                    end = rows[top].find("┐")
                    bottom = next((i for i in range(top+1, len(rows)) if "AGENT OPS" in rows[i][:end]), len(rows))
                    if end > 0:
                        listing = "\n".join(row[:end] for row in rows[top+1:bottom])
            if (all(part in frame for part in expected) and all(part in thread for part in chat)
                    and all(part in listing for part in tree)):
                if since is None:
                    since = time.monotonic()
                if time.monotonic() - since >= steady:
                    return thread
            else:
                since = None
        screen = "\n".join(
            " ".join(line.split()) for line in self.screen.display if any(c.isalpha() for c in line)
        )
        raise AssertionError(f"Missing stable frame {expected!r}, chat {chat!r}, tree {tree!r}\n{screen}")

    def quit(self):
        self.send("\x11")  # Ctrl+Q
        deadline = time.monotonic() + 10
        while self.editor.poll() is None and time.monotonic() < deadline:
            self.pump()
        if self.editor.poll() != 0:
            raise AssertionError(f"Nit did not exit cleanly ({self.editor.returncode})")


def exercise_single(terminal, workspace, home):
    """Auto routing is enabled. A direct turn still checks reported sources and models."""
    terminal.wait("READY")
    terminal.send("@single Implement StallMixed with tests and documentation")
    terminal.wait(chat=(" Single ",))
    terminal.send("\r")
    terminal.wait("Allow workspace edits?")
    assert not (home / "turns").exists()
    terminal.click("Allow & send")
    terminal.wait(
        "REVIEW MODELS", "2 files scanned", "1 model · 0 passed", "queue.nit-model.json",
        chat=("Fixture stall complete",), tree=("change.py",),
    )
    terminal.send("RepairMixed\r")
    terminal.wait(
        "BRANCH SCAN", "2 files scanned", "1 model · 1 passed",
        chat=("Fixture resume complete",),
    )
    assert (home / "turns").read_text().splitlines() == ["stall", "resume"]
    assert not (workspace / "executed").exists()
    terminal.quit()
    print("Single-agent edit and follow-up each checked the reported source and model.")


def exercise_earlier_model(terminal, workspace, home):
    # File names also appear in NITTree. Inspect the verification pane itself.
    def pane():
        rows = terminal.screen.display
        top = next(i for i, row in enumerate(rows) if " VERIFICATION " in row)
        left = rows[top].index(" VERIFICATION ") - 1
        bottom = next(i for i in range(top + 1, len(rows)) if rows[i].endswith("┘"))
        return "\n".join(row[left:] for row in rows[top + 1:bottom])

    terminal.wait("READY")
    terminal.send("RepairMixed\r")
    terminal.wait("1 model · 1 passed", chat=("Fixture resume complete",))
    terminal.send("BreakEdge\r")
    current = ("SYNTAX", "1 file scanned", "Earlier model")
    # The PTY can split a repaint between the heading and the model path.
    terminal.wait(*current, chat=("Fixture broken complete",), steady=0.15)
    overview = pane()
    assert "edge.c" in overview and "queue" in overview, overview

    terminal.send("ClaimProof\r")
    terminal.wait(*current, chat=("invented.nit-model.json passed.",), steady=0.3)
    terminal.send(":verification\rw")
    # The previous overview also says "Earlier model". Wait for the last
    # detail unique to this report before checking the rows above it.
    terminal.wait("saved snapshot", "1 file scanned", "Reported paths", "Earlier model",
                  "Every stream reaches done within 1 event")
    report = pane()
    assert "edge.c" in report.partition("Reported paths")[2], report
    assert "queue.nit-model.json" in report.partition("Earlier model")[2], report
    assert "Every stream reaches done within 1 event" in report and "1 events" not in report, report
    assert "invented" not in report and "PROOF PASSED" not in report, report
    assert (home / "turns").read_text().splitlines() == ["resume", "broken", "claim"]
    terminal.quit()
    print("The earlier model stayed separate from the C syntax scan and a claim in chat.")


def exercise(terminal, workspace, home):
    terminal.wait("READY", "Workspace · on demand", steady=0.6)
    assert not (home / "turns").exists()
    print("Startup stayed idle.")

    terminal.send("CreateGuard\r")
    first = ("CONSTANT IF", "Run 1 ", "Reported by gpt-fixture", "1 file scanned", "change.py:3")
    terminal.wait(*first, "Always false for integer x", chat=("Fixture create complete",), tree=("change.py",))
    assert "x < 0" in (workspace / "change.py").read_text()
    print("NITTree showed the agent file. Run 1 found the impossible guard once.")

    # Keep the second turn live until the terminal has drawn its working panel.
    hold = home / "hold-read"
    hold.touch()
    try:
        terminal.send("ReadOnly\r")
        terminal.wait("1 agent active", chat=("Fixture create complete", "ReadOnly", "Working", "●", "Fixture Writer"), steady=0.4)
        header = next(row for row in terminal.screen.display if "1 agent active" in row)
        assert "Heartbeat " in header and "No heartbeat" not in header, header
    finally:
        hold.unlink()
    conversation = (
        "CreateGuard", "Fixture create complete", "ReadOnly", "Fixture read complete",
        "other.js", "without edits.", "const unchanged = true;",
    )
    thread = terminal.wait(*first, chat=conversation, steady=1)
    assert "Working" not in thread
    positions = [thread.index(part) for part in conversation]
    assert positions == sorted(positions), thread
    print("Both replies and the read-only code snippet appeared in order. Run 1 stayed unchanged.")

    terminal.send("RepairGuard\r")
    terminal.wait(
        "BRANCH SCAN", "Run 2 ", "Reported by gpt-fixture", "1 file scanned",
        "change.py:3", "→ true", "→ false", chat=("Fixture repair complete",),
    )
    assert "x < 3" in (workspace / "change.py").read_text()
    print("Run 2 found both outcomes in the isolated condition model.")

    # Both turns pass the Python guard. A separate progress failure must
    # still take priority in the live overview until that model is fixed.
    terminal.send("StallMixed\r")
    terminal.wait(
        "REVIEW MODELS", "Run 3 ", "2 files scanned", "1 model · 0 passed",
        "queue.nit-model.json", "Both outcomes in the model", chat=("Fixture stall complete",), steady=0.3,
    )
    terminal.send("RepairMixed\r")
    terminal.wait(
        "BRANCH SCAN", "Run 4 ", "2 files scanned", "1 model · 1 passed",
        chat=("Fixture resume complete",),
    )
    print("A failing model stayed visible alongside a passing guard until repair.")

    terminal.send("RejectedModel\r")
    terminal.wait("Run 4 ", chat=("↳ Failed · model unavailable for this account",), steady=0.5)
    frame = "\n".join(terminal.screen.display)
    assert frame.count("↳ Failed") == 1
    assert "sensitive response" not in frame
    print("Structured provider rejection was explained without echoing the response.")

    hold.touch()
    try:
        terminal.send("ReadOnly\r")
        terminal.wait("Recent error", chat=("Working", "●", "Fixture Writer"), steady=0.3)
        header = next(row for row in terminal.screen.display if "Recent error" in row)
        assert "1 agent active" in header and "Error · see diagnostics" not in "\n".join(terminal.screen.display[:3]), header
        terminal.send("/abort\r")
        stopped = terminal.wait(chat=("↳ Aborted",), steady=0.3)
        assert stopped.count("↳ Aborted") == 1 and "Working" not in stopped
    finally:
        hold.unlink()
    terminal.send("AfterStop\r")
    terminal.wait("Run 4 ", chat=("↳ Aborted", "AfterStop", "Ready for the next request."))
    print("Direct /abort stopped one held turn. The next prompt completed.")

    terminal.send(":verification\rv")
    terminal.wait(
        "CONSTANT IF", "Run 5 ", "Workspace", "4 files scanned",
        "3 conditions in 3 files", "other.js:1",
    )
    assert (home / "turns").read_text().splitlines() == [
        "create", "read", "repair", "stall", "resume", "rejected", "read", "recovered",
    ]
    assert not (workspace / "executed").exists()
    print("Manual v scanned Python, JavaScript and Go and found the unrelated JavaScript guard.")
    terminal.quit()


def exercise_broadcast(terminal, workspace, home):
    terminal.wait("READY")
    for request, label in [("InspectBoth", "inspect"), ("CompareBoth", "compare")]:
        terminal.send(f"@all {request}\r")
        thread = terminal.wait(
            chat=(request, f"Writer checked {label}.", f"Echo checked {label}."), steady=0.3,
        )
        assert thread.count(request) == 1, thread
        assert "team update" not in thread, thread
    assert thread.count("[Artifacts]") == 4, thread
    assert (home / "turns").read_text().splitlines() == ["inspect", "inspect", "compare", "compare"]
    print("Both addressed agents replied to each broadcast in the same conversation.")
    terminal.quit()


def exercise_swarm(terminal, workspace, home):
    terminal.wait("READY")
    hold = home / "hold-summary"
    hold.touch()
    try:
        terminal.send("@swarm 2 t=parallel Inspect the JavaScript guard.\r")
        terminal.wait(chat=("Synthesizing", "●", "Fixture Writer"))
    finally:
        hold.unlink()
    thread = terminal.wait(
        chat=("2 team updates", "Team summary", "The guard always fails.", "No files changed."),
        steady=0.5,
    )
    assert thread.count("team update") == thread.count("Team summary") == 1, thread
    assert thread.index("Team summary") < thread.index("The guard always fails."), thread
    for detail in ("Private planner notes", "Private worker notes", "SWARM_TASK_COMPLETE", '"agent_id"'):
        assert detail not in thread, thread
    assert (home / "turns").read_text().splitlines() == ["plan", "worker", "summary"]
    # The expanded team names the worker from this mission's task record.
    snapshot, = workspace.glob(".nit/swarm/*/run.json")
    worker, = json.loads(snapshot.read_text())["tasks"]
    assert worker["id"] == "inspect" and worker["callsign"]
    terminal.send("\x0f")  # Ctrl+O
    expanded = terminal.wait(
        chat=("▾ 2 team updates", "↳ Plan", f"↳ {worker['callsign']} · gpt-fixture", "Team summary")
    )
    assert expanded.count("[Artifacts]") == 3, expanded
    terminal.send("\x0f")
    collapsed = terminal.wait(chat=("▸ 2 team updates", "Team summary"))
    assert collapsed.count("[Artifacts]") == 1, collapsed
    terminal.wait(chat=("Mission · Done",))
    terminal.send("Which file should I inspect?\r")
    followup = terminal.wait(
        chat=("The guard always fails.", "Which file should I inspect?", "Start with other.js."),
        steady=0.3,
    )
    assert followup.count("Team summary") == followup.count("2 team updates") == 2, followup
    assert (home / "turns").read_text().splitlines() == ["plan", "worker", "summary"] * 2
    print("Two parallel turns kept their context and folded each team's internal updates.")
    terminal.quit()


def exercise_task_picker(terminal, workspace, home):
    """Hold the shared prerequisite until the user has chosen a writer and sent the draft."""
    terminal.wait("READY")
    hold = home / "hold-inspect"
    hold.touch()
    try:
        terminal.send("@swarm 3 t=parallel Implement a simulation and terminal.\r")
        terminal.click("Allow & send")
        terminal.wait(chat=("Checking prerequisites.",))
        terminal.send("Use C17\r")
        terminal.wait("Choose a task", "integrate-simulation", "integrate-terminal", "Simulation", "Terminal")
        terminal.click("integrate-terminal", row_contains="Terminal")
        thread = terminal.wait(chat=("To integrate-terminal", "Use C17"), steady=0.1)
        assert "Queued for" not in thread, thread
        assert not list(workspace.glob(".nit/swarm/*/followups/*.json"))
        terminal.send("\r")
        terminal.wait(chat=("Queued for integrate-terminal",))
    finally:
        hold.unlink()
    terminal.wait(chat=("Delivered to integrate-terminal", "Mission · Done"))
    assert len(list(workspace.glob(".nit/swarm/*/followups/*.json"))) == 1
    assert (home / "terminal").read_text().count("Use C17") == 1
    assert "Use C17" not in (home / "simulation").read_text()
    terminal.quit()
    print("The task picker kept the draft until Enter and delivered it only to the selected writer.")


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
        '#!/bin/sh\nset -eu\necho started >> "$HOME/checker-starts"\n'
        'case " $* " in *" --cover "*) ;; '
        '*) echo proof >> "$HOME/proofs" ;; esac\n'
        f'PATH=/usr/bin:/bin exec {shlex.quote(str(cbmc))} "$@"\n'
    )
    checker.chmod(0o700)
    return ["--require-proof", "proof.c", "--proof-source", "edge.c", "--proof-source", "edge.h"]


def exercise_late_claude_catalog(terminal, workspace, home):
    """Discovery after a sessionless reply must keep the original chat selected."""
    hold = home.parent / "bin/claude.hold"
    chat = ("SilentEdge", "All checks passed.", "To claude")
    try:
        terminal.wait("READY", "loading models", chat=("To claude",))
        terminal.send("@single SilentEdge\r")
        terminal.wait("Agents idle", chat=chat)
    finally:
        hold.unlink(missing_ok=True)

    # The collapsed roster hides model names. Observe discovery in the picker
    # without selecting the new model, then check the unobstructed thread.
    terminal.send("@sonn")
    terminal.wait(chat=("@agent sonnet",))
    terminal.send("\x7f" * len("@sonn"))
    thread = terminal.wait(chat=("@ agents, files & actions",))
    missing = [part for part in chat if part not in thread]
    assert not missing, f"Claude discovery lost {missing!r} from the original chat"
    assert (home / "turns").read_text().splitlines() == ["claude"]
    terminal.quit()
    print("Late Claude discovery preserved the sessionless reply and recipient.")


def exercise_claude_proof(terminal, workspace, home):
    terminal.wait("READY", "sonnet")
    assert not (home / "checker-starts").exists()
    # Skip intake so the only provider process that can edit is the direct turn.
    terminal.send("@single SilentEdge\r")
    terminal.wait(
        "PROOF FAILED", "CBMC", "Inputs changed · author unknown", "Workspace · on demand",
        chat=("All checks passed.",), steady=0.3,
    )
    frame = "\n".join(terminal.screen.display)
    assert not any(label in frame for label in ("Reported by", "file scanned", "files scanned")), frame
    assert (home / "turns").read_text().splitlines() == ["claude"]
    assert (home / "proofs").read_text().splitlines() == ["proof"]
    assert "return pos > 0" in (workspace / "edge.c").read_text()
    terminal.quit()
    print("CBMC caught the silent Claude edit despite the passing claim in chat.")


def exercise_silent_proof(terminal, workspace, home):
    log = home / "proofs"
    starts = home / "checker-starts"
    terminal.wait("READY", steady=0.4)
    terminal.send("ReadOnly\r")
    terminal.wait("READY", chat=("Fixture read complete",), steady=0.4)
    assert not starts.exists()

    # The fixture has started, so its pre-launch snapshot is already taken.
    # It only inspects other.js. A separate writer changes the reviewed header.
    header = workspace / "edge.h"
    hold = home / "hold-read"
    hold.touch()
    try:
        terminal.send("ReadOnly\r")
        terminal.wait("1 agent active", chat=("Working", "●", "Fixture Writer"))
        header.write_text("#define WIDTH 5\n")
        terminal.wait("1 agent active", chat=("Working",), steady=0.6)
        assert not starts.exists()
    finally:
        hold.unlink()
    terminal.wait(
        "PROOF PASSED", "Inputs changed · author unknown", "Workspace · on demand",
        chat=("Fixture read complete",), steady=0.4,
    )
    frame = "\n".join(terminal.screen.display)
    assert not any(label in frame for label in ("Reported by", "file scanned", "files scanned")), frame
    assert log.read_text().splitlines() == ["proof"]
    print("The concurrent edit triggered one proof after the turn, with no author attributed.")

    # An idle save invalidates the displayed proof without launching CBMC.
    before_save = starts.read_bytes()
    header.write_text("#define WIDTH 6\n")
    terminal.wait("READY", "Agents idle", steady=0.8)
    assert "author unknown" not in "\n".join(terminal.screen.display)
    assert starts.read_bytes() == before_save
    print("The idle save cleared the result without starting a checker.")

    for prompt, turn, result, checks in [
        ("ShellEdge", "shell", "PROOF FAILED", 2),
        ("RepairEdge", "fixed", "PROOF PASSED", 3),
        ("RemoveEdge", "removed", "INCONCLUSIVE", 3),
        ("RepairEdge", "fixed", "PROOF PASSED", 4),
        ("SwapHarness", "swapped", "INCONCLUSIVE", 4),
    ]:
        terminal.send(prompt + "\r")
        terminal.wait(result, chat=(f"Fixture {turn} complete",), steady=0.4)
        assert log.read_text().splitlines() == ["proof"] * checks, prompt
        print(f"{prompt} produced {result}. Total proof runs {checks}.")
    assert not (workspace / "executed").exists()
    terminal.quit()


def exercise_proof(terminal, home):
    log = home / "proofs"
    terminal.wait("READY", steady=0.6)
    assert not log.exists()
    cases = [
        ("BreakEdge", "broken", "PROOF FAILED", 1),
        ("RepairEdge", "fixed", "PROOF PASSED", 2),
        ("ReadOnly", "read", "PROOF PASSED", 2),
        ("CreateGuard", "create", "CONSTANT IF", 2),
        ("HeaderEdit", "header", "PROOF PASSED", 3),
    ]
    for prompt, turn, result, checks in cases:
        terminal.send(prompt + "\r")
        terminal.wait(result, "1 file scanned", chat=(f"Fixture {turn} complete",), steady=0.5)
        assert log.read_text().splitlines() == ["proof"] * checks, prompt
        print(f"{prompt} produced {result}. Total proof runs {checks}.")
    terminal.send(":verification\rv")
    terminal.wait("PROOF PASSED", "Workspace", "6 files scanned", steady=0.5)
    assert log.read_text().splitlines() == ["proof"] * 4
    assert not (home.parent / "workspace" / "executed").exists()
    terminal.quit()


def run(
    binary, base, cbmc=None, *, fallback=False, stall_probe=False,
    codex=None, scenario=None, session=False, auto_swarm=False, second_agent=False, extra_args=(), runtime="exec",
    claude=False, hold_catalog=False, claude_fixture=None,
):
    workspace, home = base / "workspace", base / "home"
    for directory in ("workspace", "home", "codex-home", "bin", "tmp", "cache", "config", "state", "data"):
        (base / directory).mkdir(parents=True)
    # This unrelated failure would prevent BRANCH SCAN on a workspace-wide scan.
    (workspace / "other.js").write_text("function f(y) { if (y > 2 && y < 2) return; }\n")
    (workspace / "other.go").write_text("package demo\nfunc f(z int) { if z > 0 && z < 5 {} }\n")
    model = dict(
        slug="gpt-fixture", display_name="Fixture Writer", visibility="list", context_window=8192,
    )
    models = [model]
    if second_agent:
        models.append({**model, "slug": "gpt-echo", "display_name": "Echo"})
    (base / "codex-home/models_cache.json").write_text(json.dumps({"models": models}))
    # Some graphical terminals omit ~/.local/bin. Auto must probe and run
    # the same executable that the roster discovered there.
    provider = "claude" if claude else "codex"
    fixture = home / ".local/bin/codex" if fallback else base / "bin" / provider
    fixture.parent.mkdir(parents=True, exist_ok=True)
    fixture.write_text(CLAUDE if claude else (codex if codex is not None else CODEX))
    fixture.chmod(0o700)
    if claude_fixture is not None:
        (base / "bin/claude").write_text(CLAUDE_PROBE + claude_fixture)
        (base / "bin/claude").chmod(0o700)
        provider = "all"
    if hold_catalog:
        fixture.with_suffix(".hold").touch()
    if stall_probe:
        (home / "stall-probe").touch()
    # No inherited credentials, executable search path, Git settings or user profiles.
    env = dict(
        HOME=str(home), CODEX_HOME=str(base / "codex-home"), PATH=str(base / "bin"), TMPDIR=str(base / "tmp"),
        FIXTURE_ROOT=str(workspace),
        XDG_CONFIG_HOME=str(base / "config"), XDG_CACHE_HOME=str(base / "cache"),
        XDG_DATA_HOME=str(base / "data"), XDG_STATE_HOME=str(base / "state"),
        TERM="xterm-256color", LANG="en_US.UTF-8", COLORTERM="truecolor",
        NIT_NO_VERSION_CHECK="1", NIT_BUILTIN_KANI="0",
    )
    if not auto_swarm:
        env["NIT_AUTO_SWARM"] = "0"
    master, slave = pty.openpty()
    try:
        fcntl.ioctl(slave, termios.TIOCSWINSZ, struct.pack("HHHH", ROWS, COLS, 0, 0))
        proof = prepare_proof(workspace, base / "bin/cbmc", cbmc) if cbmc else []
        if session:
            proof = []
        mode = "auto" if fallback else runtime
        cmd = [binary, "--agents", provider, "--codex-runtime", mode, *extra_args, *proof, str(workspace)]
        with subprocess.Popen(
            cmd, cwd=workspace, env=env, start_new_session=True, stdin=slave, stdout=slave, stderr=slave
        ) as editor:
            try:
                terminal = Terminal(master, editor)
                if fallback:
                    terminal.wait("READY", steady=0.5)
                    terminal.send("CreateGuard\r")
                    terminal.wait(
                        "CONSTANT IF", "Reported by gpt-fixture", "change.py:3",
                        chat=("Fixture create complete",),
                    )
                    terminal.quit()
                    assert (home / "probes").read_text().splitlines() == ["probed"]
                    assert not (home / "mcp-starts").exists()
                    assert (home / "turns").read_text().splitlines() == ["create"]
                    reason = "timed out" if stall_probe else "reported unsupported"
                    print(f"Auto used Codex exec outside PATH once after MCP help {reason}.")
                elif session:
                    terminal.wait("READY")
                    command = ":prove proof.c edge.c edge.h\r"
                    terminal.send(command)
                    terminal.wait("Review session proof", "proof.c", "edge.c", "edge.h", "Ctrl+R Run")
                    terminal.send("\x1b")
                    terminal.wait("READY", steady=0.3)
                    assert not (home / "proofs").exists()
                    terminal.send(command)
                    terminal.wait("Review session proof")
                    before = (workspace / "proof.c").read_text()
                    (workspace / "proof.c").write_text(before + "// replacement\n")
                    terminal.send("\x12")
                    terminal.wait("inputs changed during review", steady=0.2)
                    assert not (home / "proofs").exists()
                    (workspace / "proof.c").write_text(before)
                    terminal.send(command)
                    terminal.wait("Ctrl+R Run")
                    terminal.send("\x12")
                    terminal.wait("PROOF PASSED", "CBMC", "unwind 16", "proof.c")
                    assert (home / "proofs").read_text().splitlines() == ["proof"]
                    terminal.send(":prove proof.c other.js\r")
                    terminal.wait("PROOF PASSED", steady=0.4)
                    assert not (workspace / "executed").exists()
                    terminal.quit()
                    print("In-session proof waited for approval and ran the actual checker once.")
                elif cbmc and scenario:
                    scenario(terminal, workspace, home)
                elif cbmc:
                    exercise_proof(terminal, home)
                else:
                    (scenario or exercise)(terminal, workspace, home)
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
        run(nit, Path(temp).resolve(), auto_swarm=True, second_agent=True, scenario=exercise_single)
    with tempfile.TemporaryDirectory() as temp:
        run(nit, Path(temp).resolve(), scenario=exercise_earlier_model)
    with tempfile.TemporaryDirectory() as temp:
        run(nit, Path(temp).resolve())
    for stall_probe in (False, True):
        with tempfile.TemporaryDirectory() as temp:
            run(nit, Path(temp).resolve(), fallback=True, stall_probe=stall_probe)
    with tempfile.TemporaryDirectory() as temp:
        run(nit, Path(temp).resolve(), scenario=exercise_swarm)
    with tempfile.TemporaryDirectory() as temp:
        run(nit, Path(temp).resolve(), scenario=exercise_task_picker)
    with tempfile.TemporaryDirectory() as temp:
        run(nit, Path(temp).resolve(), second_agent=True, scenario=exercise_broadcast)
    with tempfile.TemporaryDirectory() as temp:
        run(nit, Path(temp).resolve(), claude=True, hold_catalog=True, scenario=exercise_late_claude_catalog)
    if args.cbmc:
        with tempfile.TemporaryDirectory() as temp:
            run(nit, Path(temp).resolve(), args.cbmc.resolve(strict=True))
        with tempfile.TemporaryDirectory() as temp:
            run(nit, Path(temp).resolve(), args.cbmc.resolve(strict=True), scenario=exercise_silent_proof)
        with tempfile.TemporaryDirectory() as temp:
            run(nit, Path(temp).resolve(), args.cbmc.resolve(strict=True), scenario=exercise_claude_proof, claude=True)
        with tempfile.TemporaryDirectory() as temp:
            run(nit, Path(temp).resolve(), args.cbmc.resolve(strict=True), session=True)
