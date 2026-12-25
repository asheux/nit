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
PROPOSALS = ["propose-01", "propose-02"]


def plan(prompt, turn):
    template = re.search(r"Template: `(\w+)`", prompt)[1]
    roster = prompt.split("Only assign tasks to these agent ids:")[1].split("\n- ")[0]
    lanes = re.findall(r"^  - (\S+)$", roster, re.MULTILINE)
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


def fixture():
    """Codex exec stand-in. Never execute prompts or project commands."""
    home = Path(os.environ["HOME"])
    assert Path.cwd() == Path(os.environ["FIXTURE_ROOT"])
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
    else:
        if key in PROPOSALS:
            # Neither proposer can finish before its peer starts.
            for peer in PROPOSALS:
                wait_for(home / f"{turn}-{peer}.json")
        if key == "integrate" and turn == 1:
            Path("recipe.md").write_text(RECIPE)
            emit(
                "item.completed",
                item={
                    "type": "file_change",
                    "status": "completed",
                    "changes": [{"path": "recipe.md", "kind": "add"}],
                },
            )
        notes = {
            "propose-01": f"Mild dose {20 * turn} g.",
            "propose-02": f"Strong dose {30 * turn} g.",
            "judge": f"Choose {30 * turn} g.",
            "integrate": "Saved recipe.md." if turn == 1 else "Confirmed 60 g.",
            "inspect": "Confirmed 60 g.",
        }
        body = "Private note: " + notes[key] + "\n<SWARM_TASK_COMPLETE>"
    emit("item.completed", item={"type": "agent_message", "phase": "final_answer", "text": body})
    emit("turn.completed", usage={"input_tokens": 8, "output_tokens": 6})


def check_calls(home, turn, template):
    inspection = turn == 2 and template == "lab"
    calls = (home / "calls").read_text().splitlines()
    keys = [key for n, key in (call.split("-", 1) for call in calls) if int(n) == turn]
    prompts = {}
    for key in keys:
        argv, prompt = json.loads((home / f"{turn}-{key}.json").read_text())
        prompts[key] = prompt
        expect_read_only = not (turn == 1 and key == "integrate")
        read_only = any(pair == ("-s", "read-only") for pair in zip(argv, argv[1:]))
        assert read_only == expect_read_only, (turn, key, argv)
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
    if inspection:
        assert keys == ["plan", "inspect", "summary"], keys
    else:
        assert keys[0] == "plan" and sorted(keys[1:3]) == PROPOSALS, keys
        assert keys[3:] == ["judge", "integrate", "summary"], keys
        assert f"Mild dose {20 * turn} g." in prompts["judge"]
        assert f"Strong dose {30 * turn} g." in prompts["judge"]
        assert f"Choose {30 * turn} g." in prompts["integrate"]
    assert ("Saved recipe.md." if turn == 1 else "Confirmed 60 g.") in prompts["summary"]


def conversation(terminal, workspace, home, *, mode):
    template = "bulk" if mode == "bulk" else "lab"
    prefix = "" if mode == "auto" else f"@swarm 4 t={template} "
    terminal.wait("READY")
    assert not (home / "calls").exists()
    for turn, request in enumerate([prefix + REQUEST, QUESTION], 1):
        (home / "turn").write_text(str(turn))
        terminal.send(request + "\r")
        planning = "Planning" if turn == 1 else QUESTION
        for key, label in [("plan", planning), ("summary", "Synthesizing")]:
            terminal.wait(chat=(label, "AGENT", "ELAP", "HB", "OUT"))
            (home / f"{turn}-{key}.go").touch()
        frame = terminal.wait(
            chat=("Team summary", ANSWERS[turn - 1], "Mission · Done"), steady=0.3
        )
        check_calls(home, turn, template)
        assert (workspace / "recipe.md").read_text() == RECIPE
        assert ("Auto swarm chose lab with 4 agents" in frame) == (mode == "auto")
        assert frame.count("Team summary") == frame.count("team updates") == turn, frame
        for private in ("Private plan", "Private note", "SWARM_TASK_COMPLETE", '"agent_id"'):
            assert private not in frame, frame
        assert frame.index(REQUEST) < frame.index("Team summary") < frame.index(ANSWERS[0])
        if turn == 2:
            assert frame.index(ANSWERS[0]) < frame.index(QUESTION) < frame.rindex("Team summary")
            assert frame.rindex("Team summary") < frame.index(ANSWERS[1])
        print(f"{mode} turn {turn} passed. {ANSWERS[turn - 1]}")
    terminal.quit()


def main():
    # Only the PTY driver needs pyte. The isolated fixture uses the stdlib.
    import agent_verification

    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--binary", type=Path, default=Path("target/debug/nit"))
    binary = parser.parse_args().binary.resolve(strict=True)
    command = shlex.join([sys.executable, "-IB", str(Path(__file__).resolve()), "--fixture"])
    for mode in ("lab", "auto", "bulk"):
        with tempfile.TemporaryDirectory() as temp:
            agent_verification.run(
                binary,
                Path(temp).resolve(),
                codex=f'#!/bin/sh\nexec {command} "$@"\n',
                scenario=partial(conversation, mode=mode),
                auto_swarm=(mode == "auto"),
            )


if __name__ == "__main__":
    if sys.argv[1:2] == ["--fixture"]:
        fixture()
    else:
        main()
