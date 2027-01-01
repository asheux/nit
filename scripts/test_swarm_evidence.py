"""Run a real nit swarm with offline Codex and Claude fixtures on Unix.

Requires pyte 0.8.2. Run from the repo root with
python3 scripts/test_swarm_evidence.py target/debug/nit --save runs/games/evidence

Use --agents 512 to stress the inbox. The provider queues pace active turns.
Pass a pre-change binary and --baseline to compare the same workload.
"""

import argparse
from functools import partial
import inspect
import json
import os
from pathlib import Path
import re
import shlex
import shutil
import sys
import tempfile
import time


def tick(remaining):
    # Deliberate cooldown bug at the zero boundary.
    return remaining - 1


def roster(prompt):
    section = prompt.split("Only assign tasks to these agent ids:")[1].split("\n- ")[0]
    workers = []
    for label in re.findall(r"^  - (.+)$", section, re.M):
        span = re.fullmatch(r"(\S+#swarm-\S+-clone-)01 through \1(\d+) \(inclusive\)", label)
        if span:
            workers.extend(f"{span[1]}{n:02}" for n in range(1, int(span[2]) + 1))
        else:
            workers.append(label)
    return workers


def plan(prompt):
    writer = re.search(r"Single-writer integrator: `([^`]+)`", prompt)[1]
    lanes = roster(prompt)
    others = iter(agent for agent in lanes if agent != writer)

    def task(key, role, title, deps=()):
        return dict(id=key, role=role, title=title, prompt=title, deps=deps,
                    agent_id=writer if role == "integrate" else next(others), writes=role == "integrate")

    # Each additional proposer repeats the very same check. Its arrival
    # order must never outweigh the single zero-boundary counterexample.
    timers = ["timer"] + [f"repeat-{i}" for i in range(len(lanes) - 6)]
    tasks = [task(key, "propose", "Check a running boost timer") for key in timers]
    tasks += [
        task("zero", "propose", "Check an expired boost timer"),
        task("bonus", "propose", "Check the score multiplier"),
        task("judge", "judge", "Compare the boundary checks", timers + ["zero", "bonus"]),
        task("integrate", "integrate", "Double the bonus in game/score.py", ["judge", "timer"]),
        task("review", "review", "Review what still applies after the bonus change", ["integrate"]),
    ]
    data = dict(version=2, template="lab", integrator_agent_id=writer, tasks=tasks)
    return "```json\n" + json.dumps(data) + "\n```"


def reply(key):
    if key in ("timer", "zero") or key.startswith("repeat-"):
        assert Path("game/relay.py").read_text() == inspect.getsource(tick)
        remaining = 0 if key == "zero" else 3
        actual = tick(remaining)
        outcome = "pass" if actual == max(0, remaining - 1) else "fail"
        check = f"evidence: check game/relay.py cooldown {outcome} python timer-{remaining}"
        # The same check reaches the writer directly and through the judge.
        direct = f"\n@integrate {check}" if key == "timer" else ""
        return f"Cooldown moved from {remaining} to {actual}.\n@judge {check}{direct}"
    if key == "bonus":
        assert Path("game/score.py").read_text() == "BONUS = 1\n"
        return "Single points.\n@judge evidence: check game/score.py bonus pass python score-0"
    if key == "judge":
        return ("Check the zero boundary before shipping.\n"
                "@integrate evidence: forward game/relay.py cooldown\n"
                "@integrate evidence: forward game/score.py bonus")
    if key == "integrate":
        Path("game/score.py").write_text("BONUS = 2\n")
        handoff = dict(type="swarm_artifacts", version=1, task_id=key, summary="Doubled the bonus.",
                       artifacts={"files": [{"path": "game/score.py"}]})
        return ("```json\n" + json.dumps(handoff) + "\n```\n"
                "@review evidence: forward game/relay.py cooldown\n"
                "@review evidence: forward game/score.py bonus")
    assert key == "review", key
    assert Path("game/score.py").read_text() == "BONUS = 2\n"
    return "Bonus doubled. Cooldown needs review.\n@board evidence: check game/score.py double pass python score-2"


def provider(backend):
    if backend == "codex" and "exec" not in sys.argv:
        print("codex-cli 0.100.0")
        return
    if Path.cwd() != Path(os.environ["FIXTURE_ROOT"]):
        raise RuntimeError("Unexpected fixture workspace")
    home = Path(os.environ["HOME"])
    if backend == "claude" and "--input-format" in sys.argv:
        prompt = json.loads(sys.stdin.readline())["message"]["content"]
        if isinstance(prompt, list):
            prompt = "".join(part.get("text", "") for part in prompt)
    else:
        prompt = sys.stdin.read()
    if "You are the SWARM PLANNER" in prompt:
        key, body = "plan", plan(prompt)
    elif "You are the SWARM SYNTHESIZER" in prompt:
        key, body = "summary", "Doubled the bonus. The timer can go negative."
    else:
        key = re.search(r"SWARM TASK: .*? \(([\w-]+)\)", prompt)[1]
        body = reply(key) + "\n<SWARM_TASK_COMPLETE>"
    if key in ("judge", "integrate", "review"):
        (home / f"{key}.input").write_text(prompt)
    with (home / "calls").open("a") as log:
        print(backend, key, file=log)
    if backend == "claude":
        print(json.dumps(dict(type="result", subtype="success", is_error=False, result=body)))
    else:
        print(json.dumps(dict(type="thread.started", thread_id=f"relay-{key}")))
        print(json.dumps(dict(type="turn.started")))
        print(json.dumps(dict(type="item.completed", item=dict(type="agent_message", phase="final_answer", text=body))))
        print(json.dumps(dict(type="turn.completed", usage=dict(input_tokens=8, output_tokens=6))))


def exercise(terminal, workspace, home, agents, timeout=90):
    (workspace / "game").mkdir()
    (workspace / "game/relay.py").write_text(inspect.getsource(tick))
    (workspace / "game/score.py").write_text("BONUS = 1\n")
    terminal.wait("READY", steady=0.3)
    terminal.click("▸ Claude")
    terminal.wait("[ ] sonnet")
    terminal.click("[ ]", row_contains="sonnet")
    terminal.wait("[x] sonnet")
    terminal.click("Fixture Writer")
    terminal.send("\r")
    terminal.wait("FOCUS: AGENT CHAT")
    terminal.send(f"@swarm {agents} t=lab Implement a double bonus in game/score.py "
                  "and check the cooldown in game/ for Orbital Relay.\r")
    terminal.wait("Allow workspace edits?")
    terminal.click("Allow & send")
    path = workspace / ".nit/swarm/mis-001/run.json"
    deadline = time.monotonic() + timeout
    while time.monotonic() < deadline:
        terminal.pump()
        if path.exists() and json.loads(path.read_text())["status"] in ("DONE", "ERROR", "FAILED"):
            break
    else:
        raise TimeoutError("Swarm did not finish")
    terminal.quit()


def verify(home, data, agents, path):
    from agent_board import missions

    rows = {r["claim"]: r for r in data["evidence"]}
    timer, bonus, fresh = rows["cooldown"], rows["bonus"], rows["double"]
    print(f"{timer['state']}, {timer['support']} support, {timer['against']} against, "
          f"{timer['forwards']} forwards, {bonus['stale']} stale bonus check")
    assert (timer["state"], timer["support"], timer["against"]) == ("contested", 1, 1)
    checks = {c["case"]: c for c in timer["checks"]}
    assert set(checks["timer-3"]["sources"]) == {"timer", *(f"repeat-{i}" for i in range(agents - 7))}
    assert checks["timer-0"]["sources"] == ["zero"]
    assert timer["example_failure"] == "python/timer-0"
    assert timer["forwards"] >= 2
    assert (bonus["state"], bonus["stale"], bonus["support"]) == ("unresolved", 1, 0)
    assert (fresh["state"], fresh["stale"], fresh["sources"]) == ("supported", 0, ["review"])
    assert bonus["checks"][0]["revision"] != bonus["current_revision"] == fresh["checks"][0]["revision"]
    assert data["proof_verdict"] is None
    private = missions.snapshot("Orbital Relay", path, False)
    assert all("file" not in row and "methods" not in row for row in private["evidence"])
    visible = missions.snapshot("Orbital Relay", path, True)
    reports = {r["claim"]: r for r in visible["evidence"]}
    assert reports["cooldown"]["failure_case"] == "timer-0"
    assert reports["bonus"]["stale"] == 1 and visible["proof"] is None
    notes = [note for task in visible["tasks"] for handoff in task["handoffs"]
             for note in handoff.get("mail", [])]
    assert len(notes) == agents + 1 and all(note.get("aggregated") for note in notes)
    # Check the actual prompts seen by both fixtures, not only the board.
    for task in ("judge", "integrate", "review"):
        prompt = (home / f"{task}.input").read_text()
        assert prompt.count("game/relay.py cooldown Contested pass=1 fail=1") == 1, task
        assert prompt.count("python/timer-0") == prompt.count("python/timer-3") == 1, task
        expected = "Unresolved pass=0 fail=0 stale=1" if task == "review" else "Supported pass=1 fail=0 stale=0"
        assert f"game/score.py bonus {expected}" in prompt, task


def main():
    sys.path.insert(0, str(Path(__file__).resolve().parents[1] / "crates/nit/tests"))
    from agent_verification import run

    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("binary", type=Path)
    parser.add_argument("--baseline", action="store_true", help="measure a binary without structured evidence")
    parser.add_argument("--agents", type=int, default=7, help="at least 7, including the planner")
    parser.add_argument("--save", type=Path, help="copy workspace and board data to a new directory")
    args = parser.parse_args()
    if args.agents < 7:
        parser.error("choose at least 7 agents")
    cmd = shlex.join([sys.executable, "-IB", str(Path(__file__).resolve()), "--fixture"])
    with tempfile.TemporaryDirectory(prefix="nit-evidence-") as temp:
        base = Path(temp).resolve()
        started = time.monotonic()
        run(args.binary.resolve(strict=True), base, scenario=partial(exercise, agents=args.agents, timeout=max(90, args.agents * 0.35)),
            extra_args=("--codex-max-parallel-turns", "8"),
            codex=f'#!/bin/sh\nexec {cmd} codex "$@"\n', claude_fixture=f'exec {cmd} claude "$@"\n')
        work = base / "workspace"
        path = Path(".nit/swarm/mis-001/run.json")
        data = json.loads((work / path).read_text())
        calls = (base / "home/calls").read_text().splitlines()
        assert data["status"] == "DONE", data["status"]
        assert len(data["tasks"]) == args.agents - 1, (
            f"Expected {args.agents - 1} tasks, got {len(data['tasks'])}. Check available swarm capacity."
        )
        assert {call.split()[0] for call in calls} == {"codex", "claude"}
        assert len(calls) == args.agents + 1, calls
        judge = (base / "home/judge.input").read_bytes()
        # Include the mail header but exclude ordinary task output and
        # per-turn IDs, which can vary slightly between runs.
        mail = judge.split(b"Dependency outputs", 1)[1].split(b"\n", 1)[1].split(b"\n---\nDEP: ", 1)[0]
        print(f"{len(calls)} fixture calls in {time.monotonic() - started:.2f}s, "
              f"judge prompt {len(judge)} bytes, mail {len(mail)} bytes, timer-0 received {b'timer-0' in mail}")
        assert (work / "game/score.py").read_text() == "BONUS = 2\n"
        if args.baseline:
            assert not data.get("evidence"), "This binary already supports structured evidence"
        else:
            verify(base / "home", data, args.agents, work / path)
        if args.save:
            shutil.copytree(work, args.save)
            print(args.save / path)


if __name__ == "__main__":
    if sys.argv[1:2] == ["--fixture"]:
        provider(sys.argv[2])
    else:
        main()
