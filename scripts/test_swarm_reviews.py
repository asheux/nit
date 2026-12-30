"""Check parallel repairs in a real nit terminal with offline Codex and Claude.

Requires Unix and pyte 0.8.2. Run from the repository root with
python3 -B scripts/test_swarm_reviews.py target/debug/nit
"""

import argparse
from collections import Counter
import fcntl
from functools import partial
import json
import os
from pathlib import Path
import re
import shlex
import sys
import tempfile
import time

# The provider processes use isolated Python (-I).
SCRIPT = Path(__file__).resolve()
sys.path.insert(0, str(SCRIPT.parent))
from test_swarm_scheduling import roster, task

# These IDs used to share one directory after punctuation was replaced.
FILES = {"value.1": "left.py", "value_1": "right.py"}
REVIEW = "CheckBoth"
RUN = Path(".nit/swarm/mis-001/run.json")
SIGN_OFF = "\n<SWARM_TASK_COMPLETE>"


def block(data):
    return "```json\n" + json.dumps(data) + "\n```"


def plan(prompt):
    # Distinct models let us check the recipient from the actual provider call.
    agents = roster(prompt)
    first = re.search(r"Primary integrator: `([^`]+)`", prompt)[1]
    second = next(a for a in agents if a.split("#")[0] != first.split("#")[0])
    reviewer = next(a for a in agents if a not in (first, second))
    tasks = [task("value.1", first, "integrate", "Update left.py"),
             task("value_1", second, "integrate", "Update right.py"),
             task(REVIEW, reviewer, "review", "Check both values", list(FILES))]
    return block(dict(version=2, template="parallel", integrator_agent_id=first, tasks=tasks))


def respond(prompt, model, read_only, transport):
    home = Path(os.environ["HOME"])
    if "You are the SWARM PLANNER" in prompt:
        return plan(prompt), None
    if "You are the SWARM SYNTHESIZER" in prompt:
        return "Both files checked.", None
    match = re.search(r"^SWARM TASK: .*? \(([\w.-]+)\)", prompt, re.M)
    key = match[1] if match else "repair"
    issues = re.findall(r"CHECK_([\w.-]+)", prompt)
    # Log attempts before checking the prompt so a retry cannot hide a bad dispatch.
    with (home / "calls").open("a") as log:
        print(json.dumps(dict(key=key, model=model, issues=issues, transport=transport,
                              read_only=read_only)), file=log)

    if key == "repair":
        owner, = issues
        path = FILES[owner]
        Path(path).write_text("VALUE = 2\n")
        return f"Fixed {path} and checked its value." + SIGN_OFF, path

    path = FILES.get(key)
    artifacts = {}
    if path:
        Path(path).write_text("VALUE = 1\n")
        # The terminal releases both workers together, regardless of startup time.
        with (home / "barrier").open() as barrier:
            fcntl.flock(barrier, fcntl.LOCK_SH)
        artifacts["files"] = [dict(path=path)]
    elif key == REVIEW:
        assert all(Path(p).read_text() == "VALUE = 1\n" for p in FILES.values())
        artifacts["findings"] = [
            dict(file=p, issue=f"CHECK_{side} expected 2", line=1, severity="error",
                 category="other", suggestion="Set VALUE = 2") for side, p in FILES.items()
        ]
    else:
        assert key == "review-repairs"
        assert all(Path(p).read_text() == "VALUE = 2\n" for p in FILES.values())
        artifacts = dict(findings=[], notes=["Read both saved files. Each now contains VALUE = 2."])
    report = dict(type="swarm_artifacts", version=1, task_id=key, summary=f"Finished {key}",
                  artifacts=artifacts)
    return block(report) + SIGN_OFF, path


def send(**event):
    print(json.dumps(event), flush=True)


def app_server():
    for line in sys.stdin:
        request = json.loads(line)
        method, params, seq = request["method"], request.get("params", {}), request.get("id")
        if method == "initialize":
            send(id=seq, result={})
        elif method == "initialized":
            continue
        elif method == "thread/unsubscribe":
            send(id=seq, result=dict(status="unsubscribed"))
        elif method in ("thread/start", "thread/resume"):
            thread = params.get("threadId", f"{os.getpid()}-{seq}")
            model = params["model"]
            sandbox = "readOnly" if params.get("sandbox") == "read-only" else "workspaceWrite"
            send(id=seq, result=dict(thread=dict(id=thread), approvalPolicy=params.get("approvalPolicy"),
                                     sandbox=dict(type=sandbox)))
        elif method == "turn/start":
            turn = str(seq)
            send(id=seq, result=dict(turn=dict(id=turn)))
            text, path = respond(params["input"][0]["text"], model, sandbox == "readOnly", "app-server")
            items = []
            if path:
                items.append(dict(type="fileChange", status="completed", changes=[dict(path=path)]))
            items.append(dict(type="agentMessage", phase="final_answer", text=text))
            for item in items:
                send(method="item/completed", params=dict(threadId=thread, turnId=turn, item=item))
            send(method="turn/completed", params=dict(threadId=thread, turn=dict(id=turn, status="completed")))
        else:
            raise AssertionError(method)


def provider(backend):
    if backend == "codex" and "exec" not in sys.argv and "--listen" not in sys.argv:
        print("codex-cli 0.100.0")
        return
    if Path.cwd() != Path(os.environ["FIXTURE_ROOT"]):
        raise RuntimeError("Unexpected fixture workspace")
    if backend == "claude":
        if "--input-format" in sys.argv:
            prompt = json.loads(sys.stdin.readline())["message"]["content"]
            if isinstance(prompt, list):
                prompt = "".join(part.get("text", "") for part in prompt)
        else:
            prompt = sys.stdin.read()
        text, path = respond(prompt, "sonnet", "MODE: read-only" in prompt, backend)
        if path:
            edit = dict(type="tool_use", id="edit", name="Edit", input=dict(file_path=path))
            result = dict(type="tool_result", tool_use_id="edit", is_error=False, content="ok")
            send(type="assistant", message=dict(content=[edit]))
            send(type="user", message=dict(content=[result]))
        send(type="result", subtype="success", is_error=False, result=text)
    elif "app-server" in sys.argv:
        app_server()
    else:
        model = sys.argv[sys.argv.index("-m") + 1]
        text, path = respond(sys.stdin.read(), model, "read-only" in sys.argv, "exec")
        send(type="thread.started", thread_id=str(os.getpid()))
        send(type="turn.started")
        if path:
            send(type="item.completed", item=dict(type="file_change", status="completed",
                                                  changes=[dict(path=path, kind="update")]))
        send(type="item.completed", item=dict(type="agent_message", phase="final_answer", text=text))
        send(type="turn.completed")


def exercise(terminal, workspace, home, mixed, runtime):
    (workspace / ".nit").mkdir(exist_ok=True)
    (workspace / ".nit/config.toml").write_text("[swarm.gates]\ndefault = 'none'\n")
    for path in FILES.values():
        (workspace / path).write_text("VALUE = 0\n")
    terminal.wait("READY", steady=0.3)
    if mixed:
        terminal.click("▸ Claude")
    name = "sonnet" if mixed else "Echo"
    terminal.wait(f"[ ] {name}")
    terminal.click("[ ]", row_contains=name)
    terminal.wait(f"[x] {name}")
    terminal.click("Fixture Writer")
    terminal.send("\r")
    terminal.wait("FOCUS: AGENT CHAT")
    # Reuse every task ID on a second request in the same mission. Each
    # plan needs its own repair round, even when the first one used it up.
    prompt = ("Update left.py and right.py in parallel. Use one writer per file, "
              "then review both files and fix any issues.")
    for prefix in ("@swarm 4 t=parallel ", "Once more. "):
        complete_round(terminal, workspace, home, prefix + prompt)
        run = json.loads((workspace / RUN).read_text())
        log = home / "calls"
        calls = [json.loads(line) for line in log.read_text().splitlines()]
        verify(workspace, run, calls, runtime, mixed)
        log.unlink()
        terminal.wait("Both files checked.", steady=0.2)
    terminal.quit()


def complete_round(terminal, workspace, home, prompt):
    run = workspace / RUN
    with (home / "barrier").open("w") as barrier:
        fcntl.flock(barrier, fcntl.LOCK_EX)
        terminal.send(prompt + "\r")
        approved = False
        deadline = time.monotonic() + 30
        waiting = True
        while time.monotonic() < deadline:
            terminal.pump()
            if not approved and any("Allow & send" in line for line in terminal.screen.display):
                terminal.click("Allow & send")
                approved = True
            if waiting and all((workspace / p).read_text() == "VALUE = 1\n" for p in FILES.values()):
                fcntl.flock(barrier, fcntl.LOCK_UN)
                waiting = False
            status = json.loads(run.read_text())["status"] if run.exists() else None
            if status in ("ERROR", "FAILED") or (not waiting and status == "DONE"):
                break
        else:
            raise TimeoutError("Writers did not overlap or the review did not finish")


def verify(workspace, run, calls, runtime, mixed):
    assert run["status"] == "DONE", (run["status"], calls)
    assert {c["transport"] for c in calls} == ({runtime, "claude"} if mixed else {runtime}), calls
    expected = [*FILES, REVIEW, "repair", "repair", "review-repairs"]
    assert Counter(c["key"] for c in calls) == Counter(expected), calls
    assert all(c["read_only"] == (c["key"] in (REVIEW, "review-repairs")) for c in calls), calls
    writers = {c["key"]: c["model"] for c in calls if c["key"] in FILES}
    repairs = [c for c in calls if c["key"] == "repair"]
    assert len(set(writers.values())) == 2 and all(len(c["issues"]) == 1 for c in repairs)
    assert {c["issues"][0]: c["model"] for c in repairs} == writers, calls
    recheck, = (c for c in calls if c["key"] == "review-repairs")
    assert set(recheck["issues"]) == set(FILES), recheck
    tasks = {t["id"]: t for t in run["tasks"]}
    for key in (*FILES, REVIEW):
        directory = tasks[key].get("evidence_dir", key)
        saved = workspace / RUN.parent / "tasks" / directory / "output.md"
        assert f"Finished {key}" in saved.read_text(), (key, directory)
    check = tasks["review-repairs"]
    assert not check["writes"] and check["agent_id"] not in {tasks[k]["agent_id"] for k in FILES}
    assert set(check["deps"]) == {k for k in tasks if tasks[k]["writes"] and k not in FILES}


def main():
    sys.path.insert(0, str(SCRIPT.parents[1] / "crates/nit/tests"))
    from agent_verification import run

    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("binary", type=Path)
    binary = parser.parse_args().binary.resolve(strict=True)
    cmd = shlex.join([sys.executable, "-IB", str(SCRIPT), "--fixture"])
    for runtime in ("exec", "app-server"):
        for mixed in (False, True):
            label = f"Codex {runtime}" + (" with Claude" if mixed else "")
            print(f"Testing {label}", flush=True)
            with tempfile.TemporaryDirectory(prefix="nit-reviews-") as temp:
                base = Path(temp).resolve()
                run(binary, base, scenario=partial(exercise, mixed=mixed, runtime=runtime), runtime=runtime,
                    extra_args=("--codex-max-parallel-turns", "4"), second_agent=not mixed,
                    codex=f'#!/bin/sh\nexec {cmd} codex "$@"\n',
                    claude_fixture=f'exec {cmd} claude "$@"\n' if mixed else None)
    print("In both rounds each writer received only its own finding. An independent reviewer checked both repairs.")


if __name__ == "__main__":
    if sys.argv[1:2] == ["--fixture"]:
        provider(sys.argv[2])
    else:
        main()
