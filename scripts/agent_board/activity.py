"""Opt-in status from a local nit single-pane terminal's text snapshot.

Only recognized status values and timings are exposed. Never send the raw
screen, arguments, prompts, approval details or provider progress text.
"""
import os
import re
import stat
import time
from collections import Counter


# A callsign may include a modifier and a generation number. Narrow live
# rows can omit the model, so match the full name before the separator.
BADGE = r"[\w@#.:+-]+(?: [A-Z][a-z]+(?: [0-9]+)?)?"

# Match nit's elapsed, heartbeat age and output age columns on a single
# terminal row. A queued worker has "--" in the elapsed column.
PROFILE = re.compile(
    rf"(?:^|[│┃])[ \t]*(?:[\w@#.:+-]+/)?({BADGE})(?: · [\w@#.:+-]+)?[ \t]+"
    r"([0-9]+(?:s|m[0-9]{2}s|h[0-9]{2}m))[ \t]+"
    r"(?:[0-9]+s|--)[ \t]+([0-9]+s|--)(?=[ \t│┃]|$)", re.M)
# Live turns with a public update can put the agent and clock in the top
# border. Require both corners so a time in a clipped title cannot match.
LIVE = re.compile(
    r"(?:^|[│┃])[ \t]*(?P<frame>╭─)?●[ \t]+(?:[\w@#.:+ -]+/)?"
    rf"(?P<agent>{BADGE})(?: #(?P<clone>\d+))?"
    r"(?: · [^│┃\r\n]*[^│┃\s])?(?(frame) ─* |[ \t]{2,})"
    r"(?P<elapsed>[0-9]+(?:s|m[0-9]{2}s|h[0-9]{2}m))(?(frame)  ─╮)"
    r"(?=[ \t]*(?:[│┃]|$))",
    re.M)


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


def approval_status(screen, mission_id):
    if "Approval required" not in screen or not ("Allow once" in screen or "Allow for turn" in screen):
        return False, None
    # The approval dialog can cover another mission. Match whole pinned
    # fields so a clone never puts its parent or a sibling on hold.
    missions = re.findall(r"(?:^|[│┃])[ \t]*Mission[ \t]+(mis-\d+|Direct chat)(?=[ \t│┃]|$)",
                          screen, re.M)
    if missions and set(missions) != {mission_id}:
        return False, None
    agents = re.findall(r"(?:^|[│┃])[ \t]*Agent[ \t]+(?:Codex|Claude)[ \t]+·[ \t]+"
                        r"([\w@#.:+-]+)(?=[ \t]*(?:[│┃]|$))", screen, re.M)
    if not agents:
        agents = re.findall(r"^Agent ([\w@#.:+-]+) Approval required\b", screen, re.M)
    return True, agents[0] if len(agents) == 1 else None


def parse(screen, mission):
    lines = screen.splitlines()
    if len(lines) < 3:
        return None
    # The thread and the roster can mention other missions. Prefer the
    # selected chat's context line, including the explicit no-mission value.
    selected = re.findall(r"(?:^|[│┃])[ \t]*mission=(mis-\d+|--)(?=[ \t│┃]|$)", screen, re.M)
    if selected:
        if set(selected) != {mission["id"]}:
            return None
    elif lines[2].strip() != mission["id"]:
        return None
    header = lines[1]
    count = re.search(r"\b([0-9]{1,8}) agents? active", header)
    heartbeat = re.search(r"Heartbeat (\d+(?:\.\d+)?s)", header)
    approval, pending_agent = approval_status(screen, mission["id"])
    if not count and "Agents idle" not in header:
        return None
    result = dict(active=int(count[1]) if count else 0,
                  heartbeat=heartbeat[1] if heartbeat else None,
                  approval=approval, workers=[])
    edits = re.search(r"Mission edits reported in ([0-9]{1,8}) files?", screen)
    if edits:
        result["edits"] = int(edits[1])
    for action in ("Running a command", "Writing", "Editing", "Planning", "Verifying"):
        if "↳ " + action in screen:
            result["action"] = action
            break
    if not result["active"]:
        return result
    # Scan the screen once, even when thousands of tasks are queued. Avoid
    # attributing stale or ambiguous timings to two rows with the same badge.
    profiles = {}
    for match in PROFILE.finditer(screen):
        badge = match[1].casefold()
        profiles[badge] = None if badge in profiles else (match[2], match[3])
    for match in LIVE.finditer(screen):
        badge = match["agent"].casefold()
        if match["clone"]:
            badge += "#clone-" + match["clone"]
        profiles[badge] = None if badge in profiles else (match["elapsed"], None)
    if not profiles and not pending_agent:
        return result
    # Terminal rows identify a worker. Several ready tasks can share that
    # worker, so only attribute the row to a uniquely identifiable turn.
    by_agent = {}
    for task in mission["tasks"]:
        if task["state"] in ("Queued", "Running", "Dispatched"):
            by_agent.setdefault(task["agent_id"], []).append(task)
    # Include older numbered badges in the same collision check. Approval
    # dialogs are still attributed exclusively by the pinned routing ID.
    badges = {}
    for agent, tasks in by_agent.items():
        legacy = agent.replace("#swarm-" + mission["id"] + "-clone-", "#clone-")
        names = {t.get("callsign") for t in tasks}
        badges[agent] = [legacy.casefold()]
        if len(names) == 1 and None not in names:
            badges[agent].append(names.pop().casefold())
    counts = Counter(badge for group in badges.values() for badge in group)
    for agent, tasks in by_agent.items():
        candidates = [t for t in tasks if t["state"] == "Running"] or tasks
        if len(candidates) != 1:
            continue
        task = candidates[0]
        matches = [profiles[b] for b in badges[agent] if counts[b] == 1 and b in profiles]
        timings = matches[0] if len(matches) == 1 else None
        waiting = agent == pending_agent
        if timings or waiting:
            result["workers"].append(dict(id=task["id"], elapsed=timings[0] if timings else None,
                                          waiting=waiting, output_age=timings[1] if timings else None))
    return result
