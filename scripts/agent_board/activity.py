"""Opt-in status from a local nit single-pane terminal's text snapshot.

Only recognized status values and timings are exposed. Never send the raw
screen, arguments, prompts, approval details or provider progress text.
"""
import os
import re
import stat
import time


def read_status(path, mission):
    if not mission["status"].startswith(("PLAN", "EXEC", "PROOF", "VERIFY", "SYNTH")):
        return None
    try:
        with os.fdopen(os.open(path, os.O_NOFOLLOW | os.O_NONBLOCK | os.O_RDONLY), "rb") as f:
            info = os.fstat(f.fileno())
            if not stat.S_ISREG(info.st_mode) or time.time() - info.st_mtime > 5:
                return None
            screen = f.read(128 * 1024).decode()
    except (OSError, UnicodeError):
        return None
    return parse(screen, mission)


def parse(screen, mission):
    lines = screen.splitlines()
    if len(lines) < 3 or not re.search(r"\b" + re.escape(mission["id"]) + r"\b", screen):
        return None
    header = lines[1]
    count = re.search(r"(\d+) agents? active", header)
    heartbeat = re.search(r"Heartbeat (\d+(?:\.\d+)?s)", header)
    approval = "Approval required" in screen and "Allow once" in screen
    if not count and "Agents idle" not in header:
        return None
    result = dict(active=int(count[1]) if count else 0,
                  heartbeat=heartbeat[1] if heartbeat else None,
                  approval=approval, workers=[])
    edits = re.search(r"Mission edits reported in (\d+) files?", screen)
    if edits:
        result["edits"] = int(edits[1])
    for action in ("Running a command", "Writing", "Editing", "Planning", "Verifying"):
        if "↳ " + action in screen:
            result["action"] = action
            break
    if not result["active"]:
        return result
    for task in mission["tasks"]:
        if task["state"] not in ("Queued", "Running", "Dispatched"):
            continue
        agent = task["agent_id"]
        short = agent.replace("#swarm-" + mission["id"] + "-clone-", "#clone-")
        profile = r"[│┃]" + re.escape(short) + r"\s+([0-9hms]+)\s+([0-9hms]+|--)\s+([0-9hms]+|--)"
        timings = re.search(profile, screen, re.I)
        waiting = approval and any("Agent " in line and agent in line for line in lines)
        if timings or waiting:
            result["workers"].append(dict(id=task["id"], elapsed=timings[1] if timings else None,
                                          waiting=waiting, output_age=timings[3] if timings else None))
    return result
