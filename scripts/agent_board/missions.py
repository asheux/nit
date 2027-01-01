"""Optional, read-only views of nit's swarm run.json snapshots.

Repeat --mission 'Label=/workspace/.nit/swarm/mis-001/run.json' to opt in.
Any numeric mis-<id> is accepted.
Each GET /missions.json returns {"missions": [...]} in command-line order.
A mission exposes its label, id, template, status, gate_selection, proof_required,
proof_verdict, proof, report_status and tasks. A task exposes id, agent_id,
role, title, state, deps (recorded task IDs), output_present and writes
(booleans). Clones may include a display-only callsign. Role, report status
and proof verdict can be null.
Optional schedule entries list agent IDs, the recorded assignment reason
and the remaining chain length at that decision, including the task itself.
Newer missions include handoffs with source task ID, dispatch index,
selection mode and UTF-8 payload bytes. For addressed notes only the type and
inclusion metadata are public by default. Claim summaries include counts and
source task IDs. Only --include-outputs can expose filtered claim names, file
basenames and methods. Commands and raw prompts are omitted.
Missing, invalid or oversized runs are omitted until a later read succeeds.
Oversized runs also appear by label in the optional errors list.
No directory discovery. When a verdict is recorded,
a matching gates/proof.json supplies proof.{verdict,checker,unwind,check_count,
checks}. Only up to 32 property IDs, statuses and harness flags are shown.
Proof details are null if the file is unavailable or inconsistent.
--include-outputs enables an optional excerpt (up to 600 characters)
from tasks/<safe-id>/output.md for Done tasks with output_present set.
It also reads .nit/agents/runs/<id>/run.json for roster_count and filtered
saved messages (at, agent_id, channel, text, task_id). Only a unique matching
task output receives a task_id. Missing logs return null and [] respectively.
When the planner and roster are known, spare_workers counts roster members
other than the planner who own no tasks in this plan, even after completion.
Use only trusted local runs. Filtering paths and sensitive-looking lines
cannot guarantee removal of confidential material from free-form prose.
"""
import argparse
import json
import os
import re
import stat
from contextlib import ExitStack
from pathlib import Path

RUN = Path(".nit/swarm/mis-001/run.json")  # Example for --help and tests
MAX_MISSIONS = 16
MIB = 1024 * 1024
DEFAULT_RUN_MIB = 8
MAX_BYTES = DEFAULT_RUN_MIB * MIB
MAX_LOG_BYTES = MAX_BYTES
MAX_GATE_BYTES = 1024 * 1024
JS_SAFE_INT = 2**53 - 1
VERDICTS = ("verified", "counterexample", "inconclusive")
PRIVATE = re.compile(r"[/\\]|(?i:password|api[_-]?key|secret|token|bearer\s|\bsk-\w{12})")


def source(spec):
    label, _, filename = spec.partition("=")
    label = label.strip()
    path = Path(filename)
    if (not label or len(label) > 80 or not label.isprintable() or PRIVATE.search(label)
            or path.parts[-4:-2] != (".nit", "swarm") or path.name != "run.json"
            or not re.fullmatch(r"mis-[0-9]+", path.parent.name)):
        raise argparse.ArgumentTypeError(f"expected Label=/workspace/{RUN}")
    try:
        return label, path.expanduser().parents[3].resolve().joinpath(*path.parts[-4:])
    except (OSError, RuntimeError) as error:
        raise argparse.ArgumentTypeError("invalid workspace") from error


class RunTooLarge(ValueError):
    """The mission metadata exceeds the operator's read limit."""


def read_file(run, limit, *parts, agent_log=False):
    # Reopen for every poll so atomic replacements show up. Refuse symlinks
    # inside the workspace and avoid blocking on a pipe in place of run.json.
    with ExitStack() as stack:
        flags = os.O_RDONLY | os.O_NOFOLLOW
        parent = None
        folders = ("agents", "runs") if agent_log else ("swarm",)
        for part in (run.parents[3], ".nit", *folders, run.parent.name, *parts[:-1]):
            parent = os.open(part, flags | os.O_DIRECTORY, dir_fd=parent)
            stack.callback(os.close, parent)
        fd = os.open(parts[-1], flags | os.O_NONBLOCK, dir_fd=parent)
        stack.callback(os.close, fd)
        info = os.fstat(fd)
        if not stat.S_ISREG(info.st_mode):
            raise ValueError
        if not agent_log and parts == (run.name,):
            # The JSON reader asks for one extra byte to detect growth while reading.
            if info.st_size >= limit:
                raise RunTooLarge
            limit = info.st_size + 1
        with os.fdopen(fd, "rb", closefd=False) as stream:
            return stream.read(limit)


def valid_field(value, identifier=False):
    # Generated IDs can grow with the roster. Keep other display fields short.
    return (isinstance(value, str) and bool(value) and value.isprintable()
            and (len(value) <= 128 or (identifier and re.fullmatch(r"[\w@#.:+-]+", value)))
            and not PRIVATE.search(value))


def field(value, nullable=False, *, identifier=False):
    if nullable and value is None:
        return None
    if not valid_field(value, identifier):
        raise ValueError
    return value


HANDOFF_MODES = {"full", "truncated", "summary", "summarized-via-judge",
                 "omitted", "findings", "duplicate"}


MAIL_KINDS = ("note", "risk", "evidence", "question", "offer")
MAIL_LINE = re.compile(r"^@\S+ \s*(?:" + "|".join(MAIL_KINDS) + r")\s*:")
HANDOFF_END = re.compile(r"[ \t]*(?:\r?\n|$)")


def task_mail(records, receiver, output, previews=None):
    """An offset is meaningful only in a completed task's matching evidence."""
    if not isinstance(records, list):
        raise ValueError
    if previews is None:
        previews = {}
    notes = []
    for record in records:
        kind, size, offset = record["kind"], record["bytes"], record["offset"]
        if (kind not in MAIL_KINDS or type(size) is not int or not 0 <= size <= JS_SAFE_INT
                or (kind == "offer" and size not in (0, len("context")))
                or type(offset) is not int or offset < 0):
            raise ValueError
        note = dict(kind=kind, bytes=size)
        if "aggregated" in record:
            if type(record["aggregated"]) is not bool:
                raise ValueError
            if record["aggregated"]:
                if size or kind != "evidence":
                    raise ValueError
                note["aggregated"] = True
        notes.append(note)
        if not size or offset >= len(output):
            continue
        # The offset points to @, after at most three spaces. Four spaces
        # would begin a Markdown code example. Reject stale offsets.
        before = output[max(0, offset - 4):offset]
        indent = before.rsplit(b"\n", 1)[-1]
        if len(indent) > 3 or indent.strip(b" "):
            continue
        prefix = f"@{receiver} ".encode()
        if not output.startswith(prefix, offset):
            continue
        # Check the kind on every receipt, even when reusing a preview.
        if offset not in previews:
            end = output.find(b"\n", offset)
            line = output[offset + len(prefix):end].removesuffix(b"\r") if end >= 0 else b""
            label, _, raw = line.partition(b":")
            if label.strip() == b"offer" and (indent or line != b"offer: context"):
                raw = b""
            # nit trims Unicode whitespace before recording the UTF-8 byte
            # count. Python also strips four separators nit rejects as controls.
            try:
                body = "" if re.search(rb"[\x1c-\x1f]", raw) else raw.decode("utf-8").strip()
            except UnicodeDecodeError:
                body = ""
            previews[offset] = (label.strip(), len(body.encode("utf-8")), excerpt(body))
        label, length, text = previews[offset]
        if label == kind.encode() and length == size and text:
            note["text"] = text
    return notes


def handoffs(records, receiver, deps, ids, outputs):
    if not isinstance(records, list):
        raise ValueError
    result, previews = [], {}
    for row in records:
        sender, mode = field(row["from_task"], identifier=True), field(row["mode"])
        dispatch, size = row["dispatch"], row["bytes"]
        if (sender == receiver or sender not in ids or mode not in HANDOFF_MODES
                or (sender not in deps and mode not in {"findings", "duplicate"})
                or type(dispatch) is not int or not 1 <= dispatch <= JS_SAFE_INT
                or type(size) is not int or not 0 <= size <= JS_SAFE_INT
                or (mode in {"omitted", "summarized-via-judge", "duplicate"} and size)):
            raise ValueError
        item = dict(from_task=sender, mode=mode, dispatch=dispatch, bytes=size)
        if "mail" in row:
            if sender not in deps:
                raise ValueError
            item["mail"] = task_mail(row["mail"], receiver, outputs.get(sender, b""),
                                     previews.setdefault(sender, {}))
        result.append(item)
    return result


def evidence_summaries(records, ids, include_outputs):
    """Reports describe agent observations, independent of the checker's verdict."""
    if not isinstance(records, list):
        raise ValueError
    rows, seen = [], set()
    key = re.compile(r"[a-zA-Z0-9_.-]{1,64}")
    for record in records:
        claim, path = record["claim"], record["file"]
        sources, methods = record["sources"], record["methods"]
        if (not key.fullmatch(claim) or not isinstance(path, str)
                or not path.isprintable() or any(c.isspace() for c in path)
                or "\\" in path or re.match(r"^[A-Za-z]:", path)
                or any(p in ("", ".", "..") for p in path.split("/")) or (path, claim) in seen
                or not isinstance(sources, list) or not 1 <= len(sources) <= len(ids)
                or not set(sources) <= ids or len(set(sources)) != len(sources)
                or not isinstance(methods, list) or not methods
                or not all(key.fullmatch(m) for m in methods)):
            raise ValueError
        seen.add((path, claim))
        counts = {k: record[k] for k in ("support", "against", "stale", "forwards")}
        if any(type(n) is not int or not 0 <= n <= JS_SAFE_INT for n in counts.values()):
            raise ValueError
        if counts["against"]:
            state = "contested" if counts["support"] else "refuted"
        else:
            state = "supported" if counts["support"] else "unresolved"
        if state != record["state"]:
            raise ValueError
        # Use the same anonymous label when a result moves up or down the
        # review queue. The process-local hash is for presentation only.
        row = dict(claim=f"Claim {hash((path, claim)) & 0xffffffff:08x}",
                   state=state, sources=sources, **counts)
        if (record.get("corroborated") is True and state == "supported"
                and counts["support"] > 1 and len(sources) > 1):
            row["corroborated"] = True
        if include_outputs:
            # Never use a reported file as a path or expose its directory.
            base = path.split("/")[-1]
            if excerpt(claim) == claim:
                row["claim"] = claim
            if re.fullmatch(r"[\w.-]{1,128}", base) and excerpt(base) == base:
                row["file"] = base
            row["methods"] = [m for m in methods if excerpt(m) == m]
            example = record.get("example_failure")
            if counts["against"] and isinstance(example, str):
                method, _, case = example.partition("/")
                if method in row["methods"] and re.fullmatch(r"[a-zA-Z0-9_.(),\[\] -]+", case) and excerpt(case) == case:
                    row["failure_case"] = case
        rows.append(row)
    return rows


def command_gates(path):
    try:
        report = read_json(path, "gates", "report.json")
        overall, gates = report["overall_ok"], report["gates"]
        if type(overall) is not bool or not isinstance(gates, list) or not 1 <= len(gates) <= 64:
            return {}
        rows = []
        for gate in gates:
            if type(gate["ok"]) is not bool:
                return {}
            rows.append(dict(name=field(gate["name"]), ok=gate["ok"]))
        if overall != all(g["ok"] for g in rows):
            return {}
        return {"gates": dict(overall_ok=overall, gates=rows)}
    except (OSError, ValueError, TypeError, KeyError, RecursionError):
        return {}


# Only publish labels nit writes itself, never an arbitrary explanation
# from a local snapshot. An older board can still show a newer assignment.
SCHEDULE_REASONS = {
    "Planned owner", "Writer ownership", "Reserved role", "Critical path",
    "Conflicting checks", "Failed check", "Recheck changed file", "Idle worker",
    "Role match", "Previous success", "Backend unavailable", "Independent review",
    "Agent request", "Retain context", "Self-check", "Independent check", "Role correction",
}


def schedule_view(records, owner, task_count):
    if not isinstance(records, list):
        raise ValueError
    history = []
    for row in records:
        before, after = field(row["from_agent"], identifier=True), field(row["to_agent"], identifier=True)
        reason, depth = row.get("reason", "Assignment"), row["depth"]
        if (not isinstance(reason, str) or type(depth) is not int or not 1 <= depth <= task_count
                or not all(re.fullmatch(r"[\w@#.:+-]+", agent) for agent in (before, after))):
            raise ValueError
        history.append(dict(from_agent=before, to_agent=after, depth=depth,
                            reason=reason if reason in SCHEDULE_REASONS else "Assignment"))
    if history and history[-1]["to_agent"] != owner:
        raise ValueError
    return history


def task_view(task, task_count):
    title, deps = task["title"], task["deps"]
    if not isinstance(title, str) or not isinstance(deps, list) or len(deps) > task_count:
        raise ValueError
    if not isinstance(task["writes"], bool) or not isinstance(task["output_present"], bool):
        raise ValueError
    if len(title) > 200 or not title.isprintable() or PRIVATE.search(title):
        title = "[redacted]"
    row = dict(id=field(task["id"], identifier=True), agent_id=field(task["agent_id"], identifier=True),
               role=field(task["role"], nullable=True), title=title, state=field(task["state"]),
               deps=[field(dep, identifier=True) for dep in deps], output_present=task["output_present"],
               writes=task["writes"])
    name = task.get("callsign")
    if (valid_field(name) and re.search(r"#swarm-mis-[0-9]+-clone-[0-9]+$", row["agent_id"])
            and re.fullmatch(r"[A-Z][a-z]+(?: [A-Z][a-z]+(?: [0-9]+)?)?", name)):
        row["callsign"] = name
    if "schedule" in task:
        try:
            row["schedule"] = schedule_view(task["schedule"], row["agent_id"], task_count)
        except (KeyError, TypeError, ValueError):
            # Never show a partial or inconsistent reassignment history.
            pass
    return row


def output_prefix(path, task, limit=8192):
    if task["state"] != "Done" or not task["output_present"]:
        return b""
    directory = task.get("evidence_dir", task["id"])
    if not isinstance(directory, str):
        return b""
    if "evidence_dir" in task:
        if not re.fullmatch(r"task~[0-9a-f]{32}", directory):
            return b""
    elif not re.fullmatch(r"[A-Za-z0-9_-][A-Za-z0-9_.-]*", directory) or directory.endswith("."):
        return b""
    try:
        return read_file(path, limit, "tasks", directory, "output.md")
    except (OSError, ValueError):
        return b""


def prose_lines(text):
    """Skip complete handoffs without treating their fields as prose."""
    text = text[:8192]
    first = len(text) - len(text.lstrip())
    cursor = skip_until = 0
    fence = None
    for raw in text.splitlines(keepends=True):
        start, cursor = cursor, cursor + len(raw)
        if start < skip_until:
            continue
        line = raw.strip()
        if fence:
            if line.startswith(fence) and not line.strip(fence[0]):
                fence = None
            continue
        if not line or MAIL_LINE.match(line):
            continue
        if line.startswith(("```", "~~~")):
            info = line.lstrip(line[0])
            fence = line[:len(line) - len(info)]
            if start > first or not line.startswith("```json"):
                continue
            # A leading JSON fence previously suppressed the whole reply.
            # Resume only after a recognized handoff and the closing fence.
            offset = cursor
        elif line.startswith("{"):
            offset = start
        elif line.startswith("[{"):
            return
        else:
            yield line
            continue
        while offset < len(text) and text[offset].isspace():
            offset += 1
        try:
            value, skip_until = json.JSONDecoder().raw_decode(text, offset)
        except (ValueError, RecursionError):
            return
        # Only a JSON fence supports a legacy envelope without a type.
        if not isinstance(value, dict):
            return
        kind = value.get("type")
        typed = isinstance(kind, str) and kind.lower() == "swarm_artifacts"
        if not typed and not (fence and "artifacts" in value):
            return
        if not HANDOFF_END.match(text, skip_until):
            return


def excerpt(text):
    # Keep prose only. Stop at the first prompt or reasoning boundary, even
    # if the closing marker lies beyond this bounded prefix.
    lines = []
    for line in prose_lines(text):
        for sentence in re.split(r"(?<=[.!?]) +", line):
            if re.search(r"(?i)prompt|reasoning|chain.of.thought|<think|<analysis|private key|"
                         r"^(?:[#* ]*)(?:system|user|assistant|developer|analysis|thinking)\b", sentence):
                return "\n".join(lines)[:600]
            if (sentence and sentence.isprintable() and not PRIVATE.search(sentence)
                    and not re.search(r"[<>{}|]|[a-zA-Z0-9_=-]{32,}|authorization|"
                                      r"(?:^|[\s`])--?[A-Za-z]|^\$ |\b(?:argv|command args)\b",
                                      sentence, re.I)
                    and not re.match(r"I(?:['’]ll| will| need| should| left)\b", sentence)):
                if lines and re.fullmatch(r"\d+[.)]", lines[-1]):
                    lines[-1] += " " + sentence
                else:
                    lines.append(sentence)
    return "\n".join(lines)[:600]


def read_json(path, *parts, agent_log=False, max_run_mib=DEFAULT_RUN_MIB):
    limit = MAX_LOG_BYTES if agent_log else (MAX_GATE_BYTES if parts[0] == "gates" else max_run_mib * MIB)
    data = read_file(path, limit + 1, *parts, agent_log=agent_log)
    if len(data) > limit:
        if not agent_log and parts == (path.name,):
            raise RunTooLarge
        raise ValueError
    return json.loads(data.decode("utf-8"))


def announcement(text):
    first = text.splitlines()[0] if text else ""
    if first.startswith("Nit requires a local proof"):
        first = first[:first.index(". ") + 1] if ". " in first else first
    elif not first.startswith(("Swarm template: ", "Swarm verify ", "Swarm deadlock:",
                               "PLAN warning:", "WARNING: task ", "Local proof ", "VERIFY result: ")):
        return ""
    if PRIVATE.search(first) or re.search(r"[<>{}]|--|prompt|instructions|analysis", first, re.I):
        return ""
    return first[:600] if first.isprintable() else ""


def saved_thread(path, tasks, mail_outputs, report_agent=None):
    outputs = {}
    for task in tasks:
        data = mail_outputs[task["id"]][:8192] if task["id"] in mail_outputs else output_prefix(path, task)
        task.pop("evidence_dir", None)
        task["excerpt"] = excerpt(data.decode("utf-8", errors="ignore"))
        if data:
            outputs.setdefault((task["agent_id"], data), []).append(task)
    empty = dict(messages=[], roster_count=None)
    try:
        log = read_json(path, "run.json", agent_log=True)
        roster, records = log["assigned_agents"], log["messages"]
        if (log["id"] != path.parent.name or not isinstance(records, list)
                or not isinstance(roster, list) or not all(isinstance(a, str) and a.strip() for a in roster)):
            return empty
    except (OSError, ValueError, TypeError, KeyError, RecursionError):
        return empty
    messages = []
    agents = set(roster)
    # The planner writes the final report. Earlier snapshots may only
    # identify it in the local turn log. Never expose the plan text.
    planners = {report_agent} if isinstance(report_agent, str) else set()
    for msg in records:
        if not isinstance(msg, dict) or msg.get("mission_id") != log["id"]:
            continue
        agent, channel, at = msg.get("agent_id"), msg.get("channel"), msg.get("at")
        raw = msg.get("text")
        if (not isinstance(raw, str) or not isinstance(agent, str)
                or not isinstance(at, str) or not re.fullmatch(r"t\+[0-9]{1,20}", at)):
            continue
        task_id = None
        if channel == "Broadcast" and agent == "swarm":
            text = announcement(raw)
        elif (channel == "Agent" and agent in agents and msg.get("kind") in (None, "plan", "synth")
              and isinstance(msg.get("turn"), dict) and msg["turn"].get("outcome") == "completed"
              and valid_field(agent, identifier=True)):
            if msg.get("kind") in ("plan", "synth"):
                planners.add(agent)
            if msg.get("kind") == "plan":
                continue
            data = raw.encode("utf-8", errors="replace")
            matches = outputs.get((agent, data[:8192]), [])
            if len(matches) == 1 and (len(data) < 8192
                                      or output_prefix(path, matches[0], len(data) + 1) == data):
                task_id = matches[0]["id"]
                text = matches[0]["excerpt"]
            else:
                text = excerpt(raw)
        else:
            continue
        if text:
            messages.append(dict(at=at, agent_id=agent, channel=channel, text=text, task_id=task_id))
    result = dict(messages=messages, roster_count=len(agents))
    owners = {t["agent_id"] for t in tasks}
    if (owners and len(planners) == 1 and planners.isdisjoint(owners)
            and (owners | planners) <= agents):
        result["spare_workers"] = len(agents - owners - planners)
    return result


def proof_details(path, verdict):
    if verdict is None:
        return None
    try:
        report = read_json(path, "gates", "proof.json")
        checks, unwind = report["checks"], report["unwind"]
        checker = re.match(r"(?:CBMC|Kani)(?: [0-9.]{1,24})?\b", report["checker"])
        if (report["verdict"] != verdict or not checker or not isinstance(checks, list)
                or type(unwind) is not int or not 1 <= unwind <= 1024):
            return None
        rows = []
        for check in checks:
            name, status = check["property"], check["status"]
            harness = check["harness_assertion"]
            if (isinstance(harness, bool) and status in ("SUCCESS", "FAILURE", "SATISFIED", "UNKNOWN")
                    and re.fullmatch(r"[A-Za-z0-9_][A-Za-z0-9_.:-]{0,127}", name)
                    and not PRIVATE.search(name)):
                rows.append(dict(property=name, status=status, harness_assertion=harness))
        rows.sort(key=lambda row: (row["status"] != "FAILURE", not row["harness_assertion"]))
        return dict(verdict=verdict, checker=checker.group(), unwind=unwind,
                    check_count=len(checks), checks=rows[:32])
    except (OSError, ValueError, TypeError, KeyError, RecursionError):
        return None


def snapshot(label, path, include_outputs, max_run_mib=DEFAULT_RUN_MIB):
    run = read_json(path, path.name, max_run_mib=max_run_mib)
    verdict = run["proof_verdict"]
    if not isinstance(run["proof_required"], bool) or verdict not in (*VERDICTS, None):
        raise ValueError
    tasks = run["tasks"]
    if run["id"] != path.parent.name or not isinstance(tasks, list):
        raise ValueError
    # The file read is byte-bounded. A valid large fan-in or a long chain
    # must not disappear just because the run passed a fixed task count.
    rows = [task_view(task, len(tasks)) for task in tasks]
    ids = {task["id"] for task in rows}
    if len(ids) != len(rows) or any(dep not in ids for task in rows for dep in task["deps"]):
        raise ValueError
    outputs = {}
    if include_outputs:
        # Bound the total read even for a large fan-out. Only the opt-in
        # view needs output.md. Each sender's prefix is reused by all readers.
        senders = {h.get("from_task") for task in tasks for h in task.get("handoffs", [])
                   if isinstance(h, dict) and h.get("mail")}
        remaining = MAX_LOG_BYTES
        for row, task in zip(rows, tasks):
            if "evidence_dir" in task:
                row["evidence_dir"] = task["evidence_dir"]
            if row["id"] in senders and remaining:
                data = output_prefix(path, row, min(remaining, 256 * 1024))
                outputs[row["id"]] = data
                remaining -= len(data)
    for task, row in zip(tasks, rows):
        if "handoffs" in task:
            row["handoffs"] = handoffs(task["handoffs"], row["id"], set(row["deps"]), ids, outputs)
    status = run["status"]
    if not re.fullmatch(r"EXEC [0-9]{1,8}/[0-9]{1,8}", status):
        status = field(status)
    thread = saved_thread(path, rows, outputs, run.get("report_agent_id")) if include_outputs else {}
    if "evidence" in run:
        try:
            thread["evidence"] = evidence_summaries(run["evidence"], ids, include_outputs)
        except (ValueError, TypeError, KeyError):
            # Optional agent reports must never hide the actual proof.
            thread["evidence"] = None
    # Follow-up turns reuse a mission directory. Old gates must not
    # appear on a new plan or while a new review is in progress.
    gates = command_gates(path) if status in ("DONE", "FAILED", "ERROR", "SYNTH") and run.get("report_present") else {}
    return dict(**thread, **gates, label=label, id=run["id"], template=field(run["template"]),
                status=status, gate_selection=field(run["gate_selection"]),
                proof_required=run["proof_required"], proof_verdict=verdict,
                proof=proof_details(path, verdict),
                report_status=field(run["report_status"], nullable=True), tasks=rows)


def collect(sources, include_outputs=False, max_run_mib=DEFAULT_RUN_MIB):
    views = []
    errors = []
    for label, path in sources:
        try:
            views.append(snapshot(label, path, include_outputs, max_run_mib))
        except RunTooLarge:
            errors.append(f"{label} exceeds the {max_run_mib} MiB limit for run.json. "
                          "For trusted runs, restart the board with a larger --max-run-mib value.")
        except (OSError, ValueError, TypeError, KeyError, RecursionError):
            # No stale state or filesystem errors in the browser.
            continue
    return {"missions": views, "errors": errors} if errors else {"missions": views}
