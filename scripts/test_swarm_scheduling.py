"""Exercise adaptive scheduling in a real nit terminal with offline providers.

Requires Unix and pyte 0.8.2. From the repository root, compare the same
Orbital Relay workload on both binaries or try a museum exhibit.

python3 scripts/test_swarm_scheduling.py target/scheduling-lab/nit-baseline --agents 160 --baseline
python3 scripts/test_swarm_scheduling.py target/debug/nit --agents 160
python3 scripts/test_swarm_scheduling.py target/debug/nit --scenario museum --agents 16

Orbital Relay includes a fixed 80 ms per check to make concurrency visible.
The museum exercise prepares two labels from a fictional local catalog.
Times describe the local fixtures. Use --save with a new directory to
keep the completed workspace and board snapshot.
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

# Isolated Python (-I) drops the script directory from the module search path.
sys.path.insert(0, str(Path(__file__).resolve().parent))
from test_swarm_evidence import exercise, tick


def roster(prompt):
    section = prompt.split("Only assign tasks to these agent ids:")[1].split("\n- ")[0]
    return re.findall(r"^  - (\S+)$", section, re.M)


def task(key, worker, role, title, deps=()):
    return dict(id=key, agent_id=worker, role=role, title=title, prompt=title,
                deps=deps, writes=role == "integrate")


def plan(prompt, scenario):
    workers = roster(prompt)
    assert "sonnet" in workers
    writer, seed, judge, reviewer, *_ = [worker for worker in workers if worker != "sonnet"]
    if scenario == "museum":
        # Both drafts start with one owner. Extra workers need no busywork.
        tasks = [
            task("catalog", seed, "analyze", "Find the maker, year and gallery for each object in facts.json"),
            task("lamp", "sonnet", "draft", "Draft the glass lamp label in ten words or fewer", ["catalog"]),
            task("kite", "sonnet", "draft", "Draft the paper kite label in ten words or fewer", ["catalog"]),
            task("accuracy", judge, "check", "Check both labels against facts.json and the word limit",
                 ["lamp", "kite"]),
            task("integrate", writer, "integrate", "Save the checked labels to labels.md", ["accuracy"]),
            task("review", reviewer, "review", "Compare labels.md with the museum catalog", ["integrate"]),
        ]
        return dict(version=2, template="lab", integrator_agent_id=writer, tasks=tasks)

    # Deliberately overload one reader, leaving other roster members idle.
    count = int(scenario.split(":", 1)[1]) if ":" in scenario else len(workers) - 3
    checks = [f"p{i}" for i in range(count)]
    role = "propose" if scenario == "baseline" else "check"
    tasks = [task("seed", seed, "producer", f"Distribute {count} boost timers")]
    tasks += [task(key, "sonnet", role, f"Check boost timer {key}", ["seed"]) for key in checks]
    tasks += [task("judge", judge, "judge", "Compare the timer checks", checks),
              task("integrate", writer, "integrate", "Double the bonus in game/score.py", ["judge"])]
    return dict(version=2, template="lab", integrator_agent_id=writer, tasks=tasks)


def artifact(path, summary):
    block = dict(type="swarm_artifacts", version=1, task_id="integrate", summary=summary,
                 artifacts={"files": [{"path": path}]})
    return "```json\n" + json.dumps(block) + "\n```"


def timer_reply(key, prompt):
    if key == "seed":
        count = int(re.search(r"Distribute (\d+) boost timers", prompt)[1])
        return "Test each timer.\n" + "\n".join(f"@p{i} note: timer={i}" for i in range(count))
    if key.startswith("p"):
        assert Path("game/relay.py").read_text() == inspect.getsource(tick)
        timer = int(re.search(r"@seed note: timer=(\d+)", prompt)[1])
        time.sleep(0.08)
        return f"Checked boost.\n@judge note: timer={timer} next={tick(timer)}"
    if key == "judge":
        count = prompt.count(" note: timer=")
        return f"Zero falls below zero.\n@integrate note: checked={count}"
    assert key == "integrate"
    Path("game/score.py").write_text("BONUS = 2\n")
    return artifact("game/score.py", "Doubled the bonus.")


FACTS = {
    "lamp": ["Glass lamp", "Iris Vale", "1923", "Gallery 2"],
    "kite": ["Paper kite", "Ken Mori", "1982", "Gallery 4"],
}
LABELS = ("# Northbank Museum\n\nGlass lamp by Iris Vale (1923), Gallery 2.\n\n"
          "Paper kite by Ken Mori (1982), Gallery 4.\n")


def museum_reply(key, prompt):
    def notes(sender):
        return re.findall(rf"^@{sender} note: (.+)$", prompt, re.M)

    if key == "catalog":
        catalog = json.loads(Path("facts.json").read_text())
        lines = [f"@{item} note: {', '.join(fields)}" for item, fields in catalog.items()]
        return "Catalog entries located.\n" + "\n".join(lines) + "\n@kite offer: context"
    if key in FACTS:
        # Drafts and the writer get their inputs through nit's actual prompts.
        row, = notes("catalog")
        name, artist, year, gallery = row.split(", ")
        return f"Draft ready.\n@accuracy note: {name} by {artist} ({year}), {gallery}."
    if key == "accuracy":
        catalog = json.loads(Path("facts.json").read_text())
        checked = []
        for item, fields in catalog.items():
            label, = notes(item)
            assert len(label.split()) <= 10 and all(field in label for field in fields)
            checked.append(f"@integrate note: {label}")
        return "Both labels match the catalog.\n" + "\n".join(checked)
    if key == "integrate":
        labels = notes("accuracy")
        assert len(labels) == 2
        Path("labels.md").write_text("# Northbank Museum\n\n" + "\n\n".join(labels) + "\n")
        return artifact("labels.md", "Prepared both labels.") + "\n@review note: Review both saved labels."
    assert key == "review"
    assert notes("integrate") == ["Review both saved labels."]
    assert Path("labels.md").read_text() == LABELS
    return "The two saved labels match the catalog."


def provider(backend, scenario):
    if backend == "codex" and "exec" not in sys.argv:
        print("codex-cli 0.100.0")
        return
    if Path.cwd() != Path(os.environ["FIXTURE_ROOT"]):
        raise RuntimeError("Unexpected fixture workspace")
    if backend == "claude" and "--input-format" in sys.argv:
        prompt = json.loads(sys.stdin.readline())["message"]["content"]
        if isinstance(prompt, list):
            prompt = "".join(part.get("text", "") for part in prompt)
    else:
        prompt = sys.stdin.read()
    if "You are the SWARM PLANNER" in prompt:
        key = "plan"
    elif "You are the SWARM SYNTHESIZER" in prompt:
        key = "summary"
    else:
        key = re.search(r"SWARM TASK: .*? \(([\w-]+)\)", prompt)[1]
    # Record failed attempts too, so a successful retry cannot hide a duplicate.
    with tempfile.NamedTemporaryFile("w", dir=os.environ["HOME"], prefix="call-", delete=False) as log:
        start = time.monotonic()
        try:
            if key == "plan":
                body = "```json\n" + json.dumps(plan(prompt, scenario)) + "\n```"
            elif key == "summary":
                body = ("Saved two museum labels." if scenario == "museum"
                        else "Doubled the bonus. A zero timer can go negative.")
            else:
                reply = museum_reply if scenario == "museum" else timer_reply
                body = reply(key, prompt) + "\n<SWARM_TASK_COMPLETE>"
        finally:
            json.dump(dict(key=key, backend=backend, prompt=prompt, start=start, end=time.monotonic()), log)
    if backend == "claude":
        print(json.dumps(dict(type="result", subtype="success", is_error=False, result=body)))
    else:
        print(json.dumps(dict(type="thread.started", thread_id=f"{scenario}-{key}")))
        print(json.dumps(dict(type="turn.started")))
        print(json.dumps(dict(type="item.completed", item=dict(type="agent_message", phase="final_answer", text=body))))
        print(json.dumps(dict(type="turn.completed", usage=dict(input_tokens=8, output_tokens=6))))


def exercise_museum(terminal, workspace, home, agents):
    (workspace / "facts.json").write_text(json.dumps(FACTS, indent=2) + "\n")
    (workspace / "labels.md").write_text("# Northbank Museum\n")
    terminal.wait("READY", steady=0.3)
    terminal.click("▸ Claude")
    terminal.wait("[ ] sonnet")
    terminal.click("[ ]", row_contains="sonnet")
    terminal.wait("[x] sonnet")
    terminal.click("Fixture Writer")
    terminal.send("\r")
    terminal.wait("FOCUS: AGENT CHAT")
    terminal.send(f"@swarm {agents} t=lab Write two Northbank Museum labels in labels.md "
                  "using facts.json. Include the maker, year and gallery. "
                  "Check each label against the catalog and a ten-word limit.\r")
    terminal.wait("Allow workspace edits?")
    terminal.click("Allow & send")
    path = workspace / ".nit/swarm/mis-001/run.json"
    deadline = time.monotonic() + 60
    while time.monotonic() < deadline:
        terminal.pump()
        if path.exists() and json.loads(path.read_text())["status"] in ("DONE", "ERROR", "FAILED"):
            break
    else:
        raise TimeoutError("Museum swarm did not finish")
    terminal.quit()


def verify_museum(base, displayed, calls, agents, moved):
    assert json.loads((base / "workspace/facts.json").read_text()) == FACTS
    assert (base / "workspace/labels.md").read_text() == LABELS
    owners = {key: task["agent_id"] for key, task in displayed.items()}
    assert moved == 1 and owners["lamp"] != owners["kite"], owners
    assert owners["kite"] == owners["catalog"], owners
    assert displayed["kite"]["schedule"][0]["reason"] == "Agent request"
    assert owners["accuracy"] not in (owners["lamp"], owners["kite"]), owners
    assert owners["review"] != owners["integrate"], owners
    assert len(set(owners.values())) < agents - 1, owners
    # Compare every selected note with the prompt received by its intended worker.
    count = 0
    for key, task in displayed.items():
        expected = [(h["from_task"], m["kind"], m["text"])
                    for h in task["handoffs"] for m in h.get("mail", [])]
        seen = re.findall(r"^@(\w+) (note|offer): (.+)$", calls[key]["prompt"], re.M)
        assert sorted(seen) == sorted(expected), (key, seen, expected)
        count += len(seen)
    assert count == 8, count
    assert "@catalog offer: context" in calls["kite"]["prompt"]
    print(f"{agents} agents available, {len(displayed)} tasks, {moved} draft reassigned, "
          f"{count} messages, both labels checked and reviewed")


def verify(base, path, agents, scenario):
    from agent_board import missions

    museum = scenario == "museum"
    baseline = scenario == "baseline"
    data = json.loads(path.read_text())
    assert data["status"] == "DONE", (data["status"], data["gate_selection"])
    board = missions.snapshot("Northbank Museum" if museum else "Orbital Relay", path, True)
    displayed = {task["id"]: task for task in board["tasks"]}
    records = [json.loads(log.read_text()) for log in (base / "home").glob("call-*")]
    calls = {r["key"]: r for r in records}
    assert len(records) == len(calls), "Duplicate dispatch"
    planned = {task["id"]: task for task in plan(calls["plan"]["prompt"], scenario)["tasks"]}
    allowed = set(roster(calls["plan"]["prompt"]))
    actual = {task["id"]: task for task in data["tasks"]}
    assert len(allowed) == agents - 1, "Roster differs from the requested size"
    assert len(data["tasks"]) == len(actual) == len(planned), (len(actual), len(planned))
    assert actual.keys() == planned.keys() and calls.keys() == {*actual, "plan", "summary"}
    assert [key for key, task in actual.items() if task["writes"]] == ["integrate"]
    moved = 0
    events = []
    reports = []
    for key, task in actual.items():
        call = calls[key]
        worker = task["agent_id"]
        original = planned[key]["agent_id"]
        assert task["role"] == planned[key]["role"], (key, task["role"])
        assert worker in allowed and worker == displayed[key]["agent_id"], key
        assert call["backend"] == ("claude" if worker == "sonnet" else "codex"), key
        mode = "writer." if key == "integrate" else "read-only"
        assert f"MODE: {mode}" in call["prompt"], key
        assert set(planned[key]["deps"]) <= set(task["deps"]), key
        if museum:
            assert set(planned[key]["deps"]) == set(task["deps"]), (key, task["deps"])
        for dep in task["deps"]:
            assert calls[dep]["end"] <= call["start"], (key, dep)
        history = task.get("schedule", [])
        assert history == displayed[key].get("schedule", []), key
        if not baseline:
            assert len(history) == 1, (key, history)
            change = history[0]
            assert (change["from_agent"], change["to_agent"]) == (original, worker)
            if museum:
                depth = {"catalog": 5, "lamp": 4, "kite": 4, "accuracy": 3, "integrate": 2, "review": 1}[key]
            else:
                depth = {"seed": 4, "judge": 2, "integrate": 1}.get(key, 3)
            assert change["reason"] and change["depth"] == depth, (key, history)
        if worker != original:
            assert task["role"] == ("draft" if museum else "check"), key
            moved += 1
        if key.startswith("p"):
            assert worker != actual["seed"]["agent_id"], key
            timer = int(key[1:])
            assert re.findall(r"@seed note: timer=(\d+)", call["prompt"]) == [str(timer)], key
            reports.append((key, str(timer), str(tick(timer))))
            events.extend([(call["start"], 1, worker), (call["end"], -1, worker)])
    if museum:
        verify_museum(base, displayed, calls, agents, moved)
        return
    assert (base / "workspace/game/score.py").read_text() == "BONUS = 2\n"
    received = re.findall(r"@(p\d+) note: timer=(\d+) next=(-?\d+)", calls["judge"]["prompt"])
    assert sorted(received) == sorted(reports), (len(received), len(reports))
    assert re.findall(r"@judge note: checked=(\d+)", calls["integrate"]["prompt"]) == [str(len(reports))]
    notes = sum(len(h.get("mail", [])) for t in displayed.values() for h in t.get("handoffs", []))
    assert notes == 2 * len(reports) + 1, notes
    active = set()
    peak = 0
    for _, change, worker in sorted(events):
        if change > 0:
            assert worker not in active, f"Concurrent dispatch on {worker}"
            active.add(worker)
        else:
            active.remove(worker)
        assert len(active - {"sonnet"}) <= 8, "Exceeded Codex parallelism limit"
        peak = max(len(active), peak)
    span = max(events)[0] - min(events)[0]
    print(f"{agents} agents, {len(reports)} checks, {moved} reassigned, peak {peak}, check span {span:.2f}s")
    if baseline:
        assert moved == 0 and peak == 1
    else:
        assert 0 < moved < len(reports) and peak > 1


def main():
    sys.path.insert(0, str(Path(__file__).resolve().parents[1] / "crates/nit/tests"))
    from agent_verification import run

    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument("binary", type=Path)
    parser.add_argument("--scenario", choices=("timers", "museum"), default="timers")
    parser.add_argument("--baseline", action="store_true", help="expect static scheduling on the original timers plan")
    parser.add_argument("--agents", type=int, default=7)
    parser.add_argument("--checks", type=int, help="schedule this many timer checks across the roster")
    parser.add_argument("--save", type=Path, help="copy workspace and board data to a new directory")
    args = parser.parse_args()
    if args.agents < 7:
        parser.error("choose at least 7 agents")
    if args.baseline and args.scenario != "timers":
        parser.error("--baseline only supports the timers scenario")
    scenario = "baseline" if args.baseline else args.scenario
    exercise_case = exercise_museum if args.scenario == "museum" else partial(exercise, timeout=max(90, args.agents * 0.35))
    if args.checks is not None:
        if scenario != "timers" or args.checks < 2:
            parser.error("--checks requires at least two checks and the adaptive timers scenario")
        scenario = f"timers:{args.checks}"
        exercise_case = partial(exercise, timeout=max(90, max(args.agents, args.checks) * 0.35))
    cmd = shlex.join([sys.executable, "-IB", str(Path(__file__).resolve()), "--fixture", scenario])
    with tempfile.TemporaryDirectory(prefix="nit-schedule-") as temp:
        base = Path(temp).resolve()
        started = time.monotonic()
        run(args.binary.resolve(strict=True), base, scenario=partial(exercise_case, agents=args.agents),
            extra_args=("--codex-max-parallel-turns", "8"),
            codex=f'#!/bin/sh\nexec {cmd} codex "$@"\n', claude_fixture=f'exec {cmd} claude "$@"\n')
        print(f"Full terminal run {time.monotonic() - started:.2f}s")
        path = Path(".nit/swarm/mis-001/run.json")
        verify(base, base / "workspace" / path, args.agents, scenario)
        if args.save:
            shutil.copytree(base / "workspace", args.save)
            print(args.save / path)


if __name__ == "__main__":
    if sys.argv[1:2] == ["--fixture"]:
        provider(sys.argv[3], sys.argv[2])
    else:
        main()
