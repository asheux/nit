"""Offline Unix PTY checks for the Agent Chat picker. Requires pyte 0.8.2.

python3 crates/nit/tests/agent_mentions.py --binary target/debug/nit
"""

import argparse
import tempfile
from pathlib import Path

import agent_verification


def bare_mentions(terminal, working):
    """Read only the picker rows, excluding the working panel and insert preview."""
    terminal.send("@")
    title = "@ Agents & actions"
    frame = terminal.wait(chat=(title, "Tab/Enter", f"{working} working"), steady=0.2)
    header, rows = frame.split(title, 1)[1].split("\n", 1)
    assert f"{working} working" in header, header
    return rows.split("╭", 1)[0].splitlines()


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


def file_before_comma(terminal, workspace, home):
    """Complete an inline file with the caret just before existing punctuation."""
    terminal.wait("READY")
    suffix = ", then check it"
    draft = "Review @file:other.js" + suffix
    terminal.send(draft)
    terminal.wait(chat=(draft,))
    terminal.send("\x1b[D" * len(suffix))
    terminal.wait(chat=("@ Mentions", "Workspace tree", draft))
    terminal.send("\t")
    frame = terminal.wait(chat=("Review `other.js`",), steady=0.2)
    assert "Review `other.js`, then check it" in frame, frame
    assert "@ Mentions" not in frame and not (home / "turns").exists(), frame
    terminal.quit()
    print("Tab preserved the comma and remaining draft without inserting a space or sending.")


def live_models(terminal, workspace, home):
    """Both broadcast recipients must be visible before unrelated suggestions."""
    terminal.wait("READY")
    hold = home / "hold-read"
    hold.touch()
    try:
        terminal.send("@all ReadOnly\r")
        terminal.wait("2 agents active", chat=("Working", "gpt-echo", "gpt-fixture"))
        rows = bare_mentions(terminal, 2)
        for model in ("gpt-echo", "gpt-fixture"):
            assert sum(model in row for row in rows) == 1, rows
        assert all("Agent" in row and "Running" in row for row in rows[:2]), rows
        assert "Mode" in rows[2], rows
        # Accept the second visible address. The draft must survive both replies.
        second = next(name for name in ("gpt-echo", "gpt-fixture") if name in rows[1])
        terminal.send("\x1b[B\t")
        address = f"@agent {second} "
        frame = terminal.wait(chat=(address,), steady=0.2)
        assert "@ Agents & actions" not in frame, frame
    finally:
        hold.unlink()
    terminal.wait("READY", chat=(address, "Fixture read complete"), steady=0.2)
    terminal.quit()
    assert (home / "turns").read_text().splitlines() == ["read", "read"]
    print("Both working models led the picker once. Tab addressed the second without sending.")


def live_task(terminal, workspace, home):
    """The prerequisite holds two writers pending until the addressed draft is sent."""
    terminal.wait("READY")
    hold = home / "hold-inspect"
    hold.touch()
    try:
        terminal.send("@swarm 3 t=parallel Implement a simulation and terminal.\r")
        terminal.click("Allow & send")
        terminal.wait(chat=("Checking prerequisites.",))
        rows = bare_mentions(terminal, 1)
        assert "inspect" in rows[0] and "Running" in rows[0], rows
        for task in ("inspect", "integrate-simulation", "integrate-terminal"):
            assert sum(task in row for row in rows) == 1, rows
        assert all("integrate-" in row and "Pending" in row for row in rows[1:3]), rows
        assert "Mode" in rows[3], rows
        assert (home / "turns").read_text().splitlines() == ["plan", "worker"]
        assert not list(workspace.glob(".nit/swarm/*/followups/*.json"))
        terminal.send("task integrate-t")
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
    for scenario in (direct, file_before_comma, live_task, live_models):
        with tempfile.TemporaryDirectory() as temp:
            agent_verification.run(
                binary, Path(temp).resolve(), scenario=scenario, second_agent=scenario in (direct, live_models),
            )
