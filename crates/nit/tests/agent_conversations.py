"""Offline Unix PTY conversations. Requires pyte as in agent_verification.py.

python3 crates/nit/tests/agent_conversations.py --binary target/debug/nit
"""

import argparse
import json
import os
import re
import shlex
import sys
import tempfile
import time
from functools import partial
from pathlib import Path

REQUEST = "Implement a coffee recipe with docs and tests for two cups."
QUESTION = "No edits. How many grams for four cups?"
ANSWERS = ["Use 30 g for two cups.", "Use 60 g for four cups."]
RECIPE = "Dose = 15 g per cup. Test: 2 cups need 30 g.\n"
OUTPUTS = {"recipe.md": RECIPE, "test_recipe.py": "assert 15 * 2 == 30\n"}
DELIVERY_FAILURES = {
    "missing": "Could not confirm 2 of 2",
    "partial": "Could not confirm 1 of 2",
    "blocked": "workspace writes were blocked",
    "raw": "Could not confirm 1 of 2",
}
PROPOSALS = ["propose-01", "propose-02"]


def plan(prompt, turn):
    template = re.search(r"Template: `(\w+)`", prompt)[1]
    roster = prompt.split("Only assign tasks to these agent ids:")[1].split("\n- ")[0]
    lanes = re.findall(r"^  - (\S+)$", roster, re.MULTILINE)
    if turn == 2:
        assert "This turn is read-only" in prompt and "Single-writer integrator:" not in prompt
        writer = lanes[-1]  # Deliberately ignore read-only guidance in bulk below.
    else:
        writer = re.search(r"Single-writer integrator: `([^`]+)`", prompt)[1]
    a, b = [lane for lane in lanes if lane != writer]

    def job(key, agent, role, description, deps=()):
        return {
            "id": key,
            "agent_id": agent,
            "role": role,
            "title": key.title(),
            "prompt": description,
            "deps": deps,
            "writes": role == "integrate",
        }

    if turn == 2 and template == "lab":
        # The runtime must not invent a writer for an inspection.
        tasks = [job("inspect", a, "review", "Check the dose in recipe.md.")]
    else:
        # Deliberately keep a writer in the bulk follow-up. The operator's
        # no-edit instruction must override the planner's choice.
        tasks = [
            job(PROPOSALS[0], a, "propose", "Compare a mild recipe."),
            job(PROPOSALS[1], b, "propose", "Compare a strong recipe."),
            job("judge", a, "judge", "Select the stronger recipe.", PROPOSALS),
            job("integrate", writer, "integrate", "Save the recipe in recipe.md.", ["judge"]),
        ]
    data = {"version": 2, "template": template, "integrator_agent_id": writer, "tasks": tasks}
    return "Private plan\n```json\n" + json.dumps(data) + "\n```"


def wait_for(path):
    deadline = time.monotonic() + 15
    while not path.exists():
        if time.monotonic() > deadline or not path.parent.exists():
            raise TimeoutError(path)
        time.sleep(0.02)


def writer_reply(home, emit):
    case = home / "delivery"
    delivery = case.read_text() if case.exists() else "complete"
    if delivery == "blocked":
        return "Workspace writes were denied.\n<SWARM_WRITE_BLOCKED>"
    for path, text in OUTPUTS.items():
        if delivery == "complete" or (delivery in ("partial", "raw") and path == "recipe.md"):
            Path(path).write_text(text)
    # Even completed provider events and a structured success claim cannot
    # substitute for the files themselves.
    emit("item.completed", item={
        "type": "file_change", "status": "completed",
        "changes": [{"path": path, "kind": "add"} for path in OUTPUTS],
    })
    handoff = {
        "type": "swarm_artifacts", "version": 1, "task_id": "integrate",
        "summary": "Saved recipe.md. Added test_recipe.py.",
        "artifacts": {"files": [{"path": path} for path in OUTPUTS]},
    }
    if delivery == "raw":
        # A brace in a JSON string must not hide the missing test file.
        handoff["summary"] = "Fixed a stray } in the example. Added test_recipe.py."
        return json.dumps(handoff) + "\n<SWARM_TASK_COMPLETE>"
    return "```json\n" + json.dumps(handoff) + "\n```\n<SWARM_TASK_COMPLETE>"


def approval_fixture(home):
    """One Codex app-server turn with two requests. Never execute a command."""
    def send(**message):
        print(json.dumps(message), flush=True)

    def receive(method):
        msg = json.loads(sys.stdin.readline())
        assert msg["method"] == method, msg
        return msg

    init = receive("initialize")
    send(id=init["id"], result={})
    receive("initialized")
    start = receive("thread/start")
    assert start["params"]["approvalPolicy"] == "on-request"
    send(id=start["id"], result={"thread": {"id": "session"}, "approvalPolicy": "on-request"})
    turn = receive("turn/start")
    send(id=turn["id"], result={"turn": {"id": "active"}})
    target = dict(threadId="session", turnId="active", cwd=str(Path.cwd()))
    for item in [
        dict(type="reasoning", text="Hidden internal text"),
        dict(type="agentMessage", phase="commentary", text=(
            "I am checking the tests. I’ll test undo in both directions. After a pickup, "
            "passengers must go back to their island. After a harbor delivery, they must "
            "return to the ferry and come off the rescued total.\nBoth cases must refund "
            "the exact fuel spent on that crossing."
        )),
    ]:
        send(method="item/completed", params=dict(target, item=item))
    send(method="item/started", params=dict(
        target, item=dict(type="commandExecution", command="never display the raw command"),
    ))
    for index, instruction in enumerate(("Use C17", "Include the smoke tests")):
        steer = receive("turn/steer")
        assert steer["params"]["expectedTurnId"] == "active", steer
        assert steer["params"]["input"][0]["text"] == instruction, steer
        wait_for(home / f"accept-{index}")
        send(id=steer["id"], result={"turnId": "active"})
    wait_for(home / "progress-seen")
    send(id=71, method="item/commandExecution/requestApproval",
         params=dict(target, itemId="check", command="make test"))
    send(id=72, method="item/permissions/requestApproval",
         params=dict(target, itemId="network", permissions={"network": {"enabled": True}}))
    for expected in [
        {"id": 71, "result": {"decision": "accept"}},
        {"id": 72, "result": {"permissions": {}, "scope": "turn"}},
    ]:
        reply = json.loads(sys.stdin.readline())
        assert reply == expected, reply
        (home / str(reply["id"])).touch()
    answer = {"type": "agentMessage", "text": """Allowed tests, declined network.

## Start playing

```bash
./play
```

| Key | Action |
|---|---|
| ← → | Select a server hall |
| Enter | Advance 30 minutes |

[Full gameplay guide](./README.md)"""}
    send(method="turn/completed", params={
        "threadId": "session", "turn": {"id": "active", "status": "completed", "items": [answer]},
    })


def approval_session(terminal, workspace, home):
    terminal.wait("READY")
    terminal.send("Check the test suite.\r")
    frame = terminal.wait(chat=("I am checking the tests.", "Running a command", "spent on that crossing."))
    assert "Hidden internal text" not in frame and "never display" not in frame, frame
    for index, instruction in enumerate(("Use C17", "Include the smoke tests")):
        terminal.send(instruction + "\r")
        pending = terminal.wait(chat=(instruction, "Sending to the active turn", "Working ..."))
        assert pending.index("Working ...") < pending.index(instruction), pending
        (home / f"accept-{index}").touch()
        frame = terminal.wait(chat=(instruction, "Accepted on the current turn", "Working ..."), steady=0.2)
        assert "Sending to the active turn" not in frame, frame
        assert frame.count("Working ...") == 1, frame
        assert frame.index(instruction) < frame.rindex("Accepted on the current turn") < frame.index("Working ..."), frame
        assert frame.index("Working ...") < frame.index("I am checking the tests."), frame
        assert frame.count("spent on that crossing.") == 1, frame
    (home / "progress-seen").touch()
    terminal.wait("Approval required", "Codex", "make test", "Allow once", "Deny")
    terminal.send("\r")
    terminal.wait("Approval required", "make test", steady=0.15)
    assert not (home / "71").exists()
    terminal.send("\x19")
    terminal.wait("Grant permissions for this turn", "Allow for turn", "Network access", "Tab then Ctrl+Y")
    # The editor can show the next card before the provider reads its reply.
    wait_for(home / "71")
    # Classic terminals can repeat Ctrl+Y as a fresh press after a long delay.
    terminal.wait("Tab then Ctrl+Y", steady=0.6)
    terminal.send("\x19")
    terminal.wait("Tab then Ctrl+Y", steady=0.15)
    assert not (home / "72").exists()
    terminal.click("Deny")
    frame = terminal.wait(chat=(
        "Allowed tests, declined network.", "code block (bash)", "1 │ ./play",
        "Key   │ Action", "Enter │ Advance 30 minutes", "Full gameplay guide → ./README.md",
    ))
    assert "|---|" not in frame and "](./README.md)" not in frame, frame
    assert frame.index("Include the smoke tests") < frame.rindex("Turn completed with your follow-up") < frame.index("Allowed tests"), frame
    assert "Working ..." not in frame, frame
    assert "I am checking the tests." not in frame, frame
    assert (home / "72").exists()
    terminal.quit()
    print("Auto off. Allowed one command and denied network access in the same turn.")


def fixture():
    """Codex exec stand-in. Never execute prompts or project commands."""
    home = Path(os.environ["HOME"])
    assert Path.cwd() == Path(os.environ["FIXTURE_ROOT"])
    if "app-server" in sys.argv:
        if "help" in sys.argv:
            print("Usage: codex app-server --listen stdio://")
        else:
            approval_fixture(home)
        return
    if "exec" not in sys.argv:
        print("codex-cli 0.100.0")
        return

    def emit(event, **fields):
        print(json.dumps(dict(type=event, **fields)), flush=True)

    prompt = sys.stdin.read()
    turn = int((home / "turn").read_text())
    if "You are the SWARM PLANNER inside nit." in prompt:
        key = "plan"
    elif "You are the SWARM SYNTHESIZER." in prompt:
        key = "summary"
    else:
        task = re.search(r"SWARM TASK: .*? \(([-\w]+)\)", prompt)
        key = task[1] if task else "unexpected"

    token = f"{turn}-{key}"
    with (home / "calls").open("a") as log:
        print(token, file=log)
    (home / f"{token}.json").write_text(json.dumps([sys.argv, prompt]))
    emit("thread.started", thread_id=token)
    emit("turn.started")
    if key in ("plan", "summary"):
        # Keep the live panel visible until the PTY observes it.
        wait_for(home / f"{token}.go")
        body = plan(prompt, turn) if key == "plan" else ANSWERS[turn - 1]
    elif key == "integrate" and turn == 1:
        body = writer_reply(home, emit)
    else:
        if key in PROPOSALS:
            # Neither proposer can finish before its peer starts.
            for peer in PROPOSALS:
                wait_for(home / f"{turn}-{peer}.json")
            if turn == 1 and not (home / "delivery").exists():
                emit("item.completed", item={
                    "type": "agent_message", "phase": "commentary",
                    "text": ("Checking a mild dose.\nConfirming the first batch."
                             if key == PROPOSALS[0] else "Checking a strong dose.\nConfirming the second batch."),
                })
                wait_for(home / "proposals-seen")
        notes = {
            "propose-01": f"Mild dose {20 * turn} g.",
            "propose-02": f"Strong dose {30 * turn} g.",
            "judge": f"Choose {30 * turn} g.",
            "integrate": "Confirmed 60 g.",
            "inspect": "Confirmed 60 g.",
        }
        mail = {
            "propose-01": "@judge risk: First batch tastes mild.",
            "propose-02": "@judge evidence: Double the dose for four cups.",
            "judge": "@integrate note: Weigh each serving.",
        }.get(key, "")
        body = "Private note: " + notes[key] + "\n" + mail + "\n<SWARM_TASK_COMPLETE>"
    emit("item.completed", item={"type": "agent_message", "phase": "final_answer", "text": body})
    emit("turn.completed", usage={"input_tokens": 8, "output_tokens": 6})


def check_calls(home, turn, template, writer_sandbox):
    inspection = turn == 2 and template == "lab"
    calls = (home / "calls").read_text().splitlines()
    keys = [key for n, key in (call.split("-", 1) for call in calls) if int(n) == turn]
    prompts = {}
    for key in keys:
        argv, prompt = json.loads((home / f"{turn}-{key}.json").read_text())
        prompts[key] = prompt
        expect_read_only = not (turn == 1 and key == "integrate")
        expected = "read-only" if expect_read_only else writer_sandbox
        assert argv.count("-s") == 1 and argv[argv.index("-s") + 1] == expected, (turn, key, argv)
        assert 'approval_policy="never"' in argv, argv
        assert (REQUEST if turn == 1 else QUESTION) in prompt, (turn, key)
        if key not in ("plan", "summary"):
            assert ("MODE: read-only" in prompt) == expect_read_only, (turn, key, prompt)
            if turn == 2:
                assert "Save the recipe in recipe.md." not in prompt, prompt
            role = "propose" if key in PROPOSALS else key
            if key == "inspect" or (key == "integrate" and turn == 2):
                role = "review"
            assert f"ROLE: {role}\n" in prompt, (turn, key, prompt)
    assert f"Template: `{template}`" in prompts["plan"]
    if turn == 2:
        assert REQUEST in prompts["plan"] and ANSWERS[0] in prompts["plan"]
        assert "First batch tastes mild." not in prompts["plan"]
        assert "Weigh each serving." not in prompts["plan"]
    if turn == 1:
        assert prompts["integrate"].count("Use metric units.") == 1
        assert all("Use metric units." not in prompts[k] for k in (*PROPOSALS, "judge"))
    if inspection:
        assert keys == ["plan", "inspect", "summary"], keys
    else:
        assert keys[0] == "plan" and sorted(keys[1:3]) == PROPOSALS, keys
        assert keys[3:] == ["judge", "integrate", "summary"], keys
        assert f"Mild dose {20 * turn} g." in prompts["judge"]
        assert f"Strong dose {30 * turn} g." in prompts["judge"]
        assert f"Choose {30 * turn} g." in prompts["integrate"]
        assert prompts["judge"].count("@propose-01 risk: First batch tastes mild.") == 1
        assert prompts["judge"].count("@propose-02 evidence: Double the dose for four cups.") == 1
        assert prompts["integrate"].count("@judge note: Weigh each serving.") == 1
        assert "First batch tastes mild." not in prompts["integrate"]
        assert "Weigh each serving." not in prompts["summary"]
    assert ("Saved recipe.md." if turn == 1 else "Confirmed 60 g.") in prompts["summary"]


def check_board(workspace, inspection):
    """The board must report the same routes that the fixture saw in its prompts."""
    from scripts.agent_board import missions

    path = workspace / missions.RUN
    sources = [missions.source(f"Fixture={path}")]
    deadline = time.monotonic() + 5
    while True:
        runs = missions.collect(sources, include_outputs=True)["missions"]
        if runs and runs[0]["status"] == "DONE" and any(
                t["id"] == ("inspect" if inspection else "integrate") for t in runs[0]["tasks"]):
            break
        assert time.monotonic() < deadline, "The final swarm snapshot is missing"
        time.sleep(0.05)

    def mail(run):
        return {(h["from_task"], t["id"], m["kind"]): m.get("text")
                for t in run["tasks"] for h in t["handoffs"] for m in h.get("mail", [])}

    expected = {} if inspection else {
        ("propose-01", "judge", "risk"): "First batch tastes mild.",
        ("propose-02", "judge", "evidence"): "Double the dose for four cups.",
        ("judge", "integrate", "note"): "Weigh each serving.",
    }
    assert mail(runs[0]) == expected, mail(runs[0])
    metadata = missions.collect(sources)["missions"][0]
    assert mail(metadata) == dict.fromkeys(expected)
    assert all(text not in json.dumps(metadata) for text in expected.values())
    return metadata


def conversation(terminal, workspace, home, *, mode):
    template = "bulk" if mode == "bulk" else "lab"
    prefix = "" if mode == "auto" else f"@swarm 4 t={template} "
    terminal.wait("READY")
    if mode == "auto":
        # The mouse switch must preserve the draft. An accidental Enter
        # cannot grant full access. Disabling it takes effect immediately.
        terminal.send("Implement ")
        terminal.click("Auto  OFF")
        terminal.wait("Enable Auto?", "outside this workspace")
        terminal.send("\r")
        terminal.wait("Enable Auto?", steady=0.1)
        terminal.click("Ctrl+Y")
        terminal.wait("Auto  ON", "Implement ")
        terminal.click("Auto  ON")
        terminal.wait("Auto  OFF", "Implement ")
        terminal.send("\x7f" * len("Implement "))
        terminal.send("/auto on\r")
        terminal.wait("Enable Auto?")
        terminal.send("\x19")
        terminal.wait("Auto  ON")
    assert not (home / "calls").exists()
    for turn, request in enumerate([prefix + REQUEST, QUESTION], 1):
        (home / "turn").write_text(str(turn))
        terminal.send(request + "\r")
        if turn == 1 and mode == "lab":
            terminal.wait("Allow workspace edits?")
            assert not (home / "calls").exists()
            terminal.click("Allow & send")
        planning = "Planning" if turn == 1 else QUESTION
        for key, label in [("plan", planning), ("summary", "Synthesizing")]:
            terminal.wait(chat=(label, "●", "Fixture Writer"))
            (home / f"{turn}-{key}.go").touch()
            if turn == 1 and key == "plan":
                terminal.wait(chat=("Checking a mild dose.", "Checking a strong dose.",
                                    "Confirming the first batch.", "Confirming the second batch."))
                if mode == "auto":
                    # Switch mid-swarm, with both workers still running.
                    # Only the later writer should receive the new grant.
                    terminal.click("Auto  ON")
                    terminal.wait("Auto  OFF")
                    terminal.click("Auto  OFF")
                    terminal.wait("Enable Auto?", "outside this workspace")
                    terminal.click("Ctrl+Y")
                    terminal.wait("Auto  ON", chat=("Checking a mild dose.", "Checking a strong dose."))
                terminal.send("Use metric units.\r")
                frame = terminal.wait(chat=("Queued for integrate · writer", "Checking a mild dose."))
                assert frame.index("Use metric units.") < frame.index("Queued for integrate") < frame.index("Checking a mild dose."), frame
                (home / "proposals-seen").touch()
        # Only test_recipe.py is eligible for automatic verification. The
        # recipe and unrelated workspace files must stay out of this scan.
        frame = terminal.wait(
            "AGENT REPORT", "Reported by ", "1 file scanned",
            chat=("Team summary", ANSWERS[turn - 1], "Mission · Done"), steady=0.3
        )
        assert "Checking a mild dose." not in frame and "Checking a strong dose." not in frame
        if turn == 1 and mode == "auto":
            terminal.send("\x0f")
            expanded = terminal.wait(chat=("▾", "Checking a mild dose.", "Checking a strong dose.", "Team summary"))
            assert expanded.count("Checking a mild dose.") == 1
            assert "Private note" not in expanded and "SWARM_TASK_COMPLETE" not in expanded
            terminal.send("\x0f")
            terminal.wait(chat=("▸", "Team summary"))
        check_calls(home, turn, template, "workspace-write" if mode == "lab" else "danger-full-access")
        board = check_board(workspace, inspection=turn == 2 and template == "lab")
        # The second turn is read-only. The scan still belongs to the
        # original writer, even when the next plan uses different workers.
        if turn == 1:
            writer = next(t for t in board["tasks"] if t["id"] == "integrate")
            reporter = writer.get("callsign", writer["agent_id"])
        terminal.wait(f"Reported by {reporter}", "1 file scanned", steady=0.1)
        for path, text in OUTPUTS.items():
            assert (workspace / path).read_text() == text
        assert ("Auto swarm chose lab with 4 agents" in frame) == (mode == "auto")
        assert frame.count("Team summary") == turn, frame
        assert frame.count("team update") >= turn, frame
        assert frame.count("Delivered to integrate · writer") == 1, frame
        assert "Queued for integrate" not in frame, frame
        for private in ("Private plan", "Private note", "SWARM_TASK_COMPLETE", '"agent_id"'):
            assert private not in frame, frame
        assert frame.index(REQUEST) < frame.index("Team summary") < frame.index(ANSWERS[0])
        if turn == 2:
            assert frame.index(ANSWERS[0]) < frame.index(QUESTION) < frame.rindex("Team summary")
            assert frame.rindex("Team summary") < frame.index(ANSWERS[1])
        print(f"{mode} turn {turn} passed. {ANSWERS[turn - 1]}")
    terminal.quit()


def failed_delivery(terminal, workspace, home, *, mode):
    terminal.wait("READY")
    (home / "turn").write_text("1")
    (home / "delivery").write_text(mode)
    (home / "1-plan.go").touch()
    (home / "1-summary.go").touch()
    terminal.send("@swarm 4 t=lab " + REQUEST + "\r")
    terminal.wait("Allow workspace edits?")
    terminal.send("\x0e")  # Ctrl+N keeps existing provider permissions.
    reason = DELIVERY_FAILURES[mode]
    frame = terminal.wait(chat=("Mission · Failed", reason), steady=0.2)
    assert "Mission · Done" not in frame and "Team summary" not in frame, frame
    terminal.quit()
    calls = (home / "calls").read_text().splitlines()
    assert calls.count("1-integrate") == 1 and "1-summary" not in calls, calls
    assert [path for path in OUTPUTS if (workspace / path).exists()] == (
        ["recipe.md"] if mode in ("partial", "raw") else []
    )
    mission = next(workspace.glob(".nit/swarm/*/run.json")).parent
    run = json.loads((mission / "run.json").read_text())
    writer = next(task for task in run["tasks"] if task["id"] == "integrate")
    assert writer["role"] == "integrate" and writer["writes"] and writer["state"] == "Failed", writer
    assert run["status"] == run["report_status"] == "FAILED", run
    assert reason in (mission / "report/final.md").read_text()
    print(f"{mode} delivery failed without a success summary.")


def main():
    # Only the PTY driver needs pyte. The isolated fixture uses the stdlib.
    import agent_verification
    sys.path.insert(0, str(Path(__file__).resolve().parents[3]))

    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--binary", type=Path, default=Path("target/debug/nit"))
    binary = parser.parse_args().binary.resolve(strict=True)
    command = shlex.join([sys.executable, "-IB", str(Path(__file__).resolve()), "--fixture"])
    with tempfile.TemporaryDirectory() as temp:
        agent_verification.run(
            binary,
            Path(temp).resolve(),
            codex=f'#!/bin/sh\nexec {command} "$@"\n',
            scenario=approval_session,
            runtime="auto",
        )
    for mode in ("lab", "auto", "bulk", *DELIVERY_FAILURES):
        scenario = failed_delivery if mode in DELIVERY_FAILURES else conversation
        with tempfile.TemporaryDirectory() as temp:
            agent_verification.run(
                binary,
                Path(temp).resolve(),
                codex=f'#!/bin/sh\nexec {command} "$@"\n',
                scenario=partial(scenario, mode=mode),
                auto_swarm=(mode == "auto"),
                extra_args=("--auto",) if mode == "bulk" else (),
            )


if __name__ == "__main__":
    if sys.argv[1:2] == ["--fixture"]:
        fixture()
    else:
        main()
