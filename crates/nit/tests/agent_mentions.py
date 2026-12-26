"""Offline Unix PTY checks for the Agent Chat picker. Requires pyte 0.8.2.

python3 crates/nit/tests/agent_mentions.py --binary target/debug/nit
"""

import argparse
import tempfile
from pathlib import Path

import agent_verification


def direct(terminal, workspace, home):
    """Dismiss a partial address, then complete a different model and a file."""
    terminal.wait("READY")
    terminal.send("/tools emit")
    terminal.wait(chat=("/ MCP tools", "emit_signal", "Local"))
    terminal.click("emit_signal", row_contains="Local")
    terminal.wait(chat=("/tools emit_signal",), steady=0.2)
    terminal.send("\r")
    terminal.wait(chat=("Local Nit MCP catalog", "No tools invoked", "required"))
    assert not (home / "turns").exists()
    prefix = "@gpt-e"
    terminal.send(prefix)
    terminal.wait(chat=("Tab/Enter", "gpt-echo", prefix))
    terminal.send("\x1b")
    frame = terminal.wait(chat=(prefix,), steady=0.2)
    assert "Tab/Enter" not in frame, frame
    terminal.send("\x7f" * len(prefix) + "@agent gpt-f")
    terminal.wait(chat=("@ Agents", "gpt-fixture", "@agent gpt-f"))
    terminal.send("\t")
    terminal.wait(chat=("@agent gpt-fixture ",))
    terminal.send("InspectBoth @other.js")
    terminal.wait(chat=("@ Mentions", "other.js"))
    terminal.send("\r")
    frame = terminal.wait(chat=("@agent gpt-fixture InspectBoth `other.js`",), steady=0.2)
    assert "@ Mentions" not in frame and not (home / "turns").exists(), frame
    terminal.send("\r")
    frame = terminal.wait(chat=("Writer checked inspect.",), steady=0.2)
    assert "Echo checked inspect." not in frame, frame
    assert (home / "turns").read_text().splitlines() == ["inspect"]
    # Selecting an inline recipient moves the address to the front without
    # swallowing the original text or sending it as part of the address.
    terminal.send("CompareBoth @gpt-e")
    terminal.wait(chat=("@ Mentions", "gpt-echo"))
    terminal.send("\t")
    terminal.wait(chat=("@agent gpt-echo CompareBoth",), steady=0.2)
    assert (home / "turns").read_text().splitlines() == ["inspect"]
    terminal.send("\r")
    frame = terminal.wait(chat=("Echo checked compare.",), steady=0.2)
    assert "Writer checked compare." not in frame, frame
    assert (home / "turns").read_text().splitlines() == ["inspect", "compare"]
    terminal.quit()
    print("Escape kept the draft. Direct and inline addresses each sent once to the chosen model.")


def live_task(terminal, workspace, home):
    """The prerequisite holds two writers pending until the addressed draft is sent."""
    terminal.wait("READY")
    hold = home / "hold-inspect"
    hold.touch()
    try:
        terminal.send("@swarm 3 t=parallel Implement a simulation and terminal.\r")
        terminal.click("Allow & send")
        terminal.wait(chat=("Checking prerequisites.",))
        terminal.send("@task integrate-t")
        terminal.wait(chat=("@ Tasks", "integrate-terminal", "Pending"))
        terminal.send("\r")
        terminal.wait(chat=("@task integrate-terminal ",))
        terminal.send("Use C17")
        frame = terminal.wait(chat=("@task integrate-terminal Use C17",), steady=0.2)
        assert "@ Tasks" not in frame and "Queued for" not in frame, frame
        assert not list(workspace.glob(".nit/swarm/*/followups/*.json"))
        terminal.send("\r")
        terminal.wait(chat=("Queued for integrate-terminal",))
    finally:
        hold.unlink()
    terminal.wait(chat=("Delivered to integrate-terminal", "Mission · Done"))
    assert len(list(workspace.glob(".nit/swarm/*/followups/*.json"))) == 1
    assert (home / "terminal").read_text().count("Use C17") == 1
    assert "@task integrate-terminal" not in (home / "terminal").read_text()
    assert "Use C17" not in (home / "simulation").read_text()
    terminal.quit()
    print("A separate Enter queued one follow-up for the chosen writer only.")


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--binary", type=Path, default=Path("target/debug/nit"))
    binary = parser.parse_args().binary.resolve(strict=True)
    for scenario in (direct, live_task):
        with tempfile.TemporaryDirectory() as temp:
            agent_verification.run(
                binary, Path(temp).resolve(), scenario=scenario, second_agent=scenario is direct,
            )
