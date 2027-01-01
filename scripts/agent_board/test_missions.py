"""Run with python3 -m unittest scripts.agent_board.test_missions."""
import argparse
import io
import json
import tempfile
import unittest
from contextlib import redirect_stderr
from http.client import HTTPConnection
from pathlib import Path
from threading import Thread

if __package__:
    from . import missions, serve
else:
    import missions
    import serve


class MissionTests(unittest.TestCase):
    def setUp(self):
        temp = tempfile.TemporaryDirectory()
        self.addCleanup(temp.cleanup)
        self.path = Path(temp.name) / missions.RUN
        self.path.parent.mkdir(parents=True)
        self.sources = [missions.source(f"Polar Window={self.path}")]
        self.task = dict(id="t1", agent_id="model#clone-01", role="propose",
                         title="Review the plan", state="Pending", deps=[],
                         output_present=False, writes=False)
        self.run = dict(id="mis-001", template="lab", status="ACTIVE",
                        gate_selection="auto:none", proof_verdict=None, proof_required=False,
                        report_status=None, tasks=[self.task])

    def test_large_mission_preserves_chain_depth_fan_in_and_claim_sources(self):
        workers = [dict(self.task, id=f"r{i}", agent_id=f"worker-{i}",
                        deps=[f"r{i-1}"] if i else []) for i in range(3000)]
        ids = [t["id"] for t in workers]
        judge = dict(self.task, id="judge", deps=ids)
        workers[0]["schedule"] = [dict(from_agent="worker-0", to_agent="worker-0",
                                       reason="Critical path", depth=len(ids) + 1)]
        report = dict(claim="timer", file="game.py", state="supported", sources=ids,
                      support=1, against=0, stale=0, forwards=2999, methods=["unit"])
        self.run.update(tasks=[*workers, judge], evidence=[report])
        self.path.write_text(json.dumps(self.run))
        view, = missions.collect(self.sources)["missions"]
        self.assertEqual(len(view["tasks"]), len(ids) + 1)
        self.assertEqual(view["tasks"][0]["schedule"], workers[0]["schedule"])
        self.assertEqual(view["tasks"][-1]["deps"], ids)
        self.assertEqual(view["evidence"][0]["sources"], ids)

    def test_optional_clone_names_survive_without_publishing_arbitrary_labels(self):
        def view(name):
            self.task["callsign"] = name
            self.path.write_text(json.dumps(self.run))
            return missions.collect(self.sources)["missions"][0]["tasks"][0]

        self.assertNotIn("callsign", view("Kestrel"))
        agent = "gpt#swarm-mis-001-clone-8100"
        self.task["agent_id"] = agent
        for name in ("Kestrel", "Arctic Kite", "Arctic Kite 2"):
            row = view(name)
            self.assertEqual((row["agent_id"], row["callsign"]), (agent, name))
        for bad in ("Secret", "Private/path", "unexpected text", "", None, []):
            self.assertNotIn("callsign", view(bad))

    def test_long_agent_ids_survive_reassignment_and_mail(self):
        owner = "vendor-model." * 10 + "v1#swarm-mis-001-clone-1099"
        self.task.update(agent_id=owner, schedule=[dict(
            from_agent="draft", to_agent=owner, depth=1, reason="Idle worker")])
        self.run["tasks"].append(dict(self.task, id="review.engine", deps=["t1"],
                                     handoffs=[dict(from_task="t1", mode="full", bytes=52,
                                                    dispatch=1)]))
        self.path.write_text(json.dumps(self.run))
        view, = missions.collect(self.sources)["missions"]
        self.assertEqual(view["tasks"][0]["agent_id"], owner)
        self.assertEqual(view["tasks"][0]["schedule"], self.task["schedule"])
        self.assertEqual(view["tasks"][1]["handoffs"][0]["from_task"], "t1")

    def test_evidence_on_unicode_files_keeps_the_conflict_and_hides_the_directory(self):
        row = dict(claim="timer", file="private/" + "港/" * 100 + "時計.rs",
                   state="contested", support=1, against=1, stale=0, forwards=0,
                   sources=["t1"], methods=["example"])
        self.run["evidence"] = [row, dict(row, file="src/clock.rs")]
        self.path.write_text(json.dumps(self.run))
        for outputs in (False, True):
            view, = missions.collect(self.sources, include_outputs=outputs)["missions"]
            self.assertIsNotNone(view["evidence"])
            self.assertEqual(len(view["evidence"]), 2)
            self.assertEqual(view["evidence"][0]["state"], "contested")
            self.assertEqual(view["evidence"][0].get("file"), "時計.rs" if outputs else None)
            self.assertNotIn("private", json.dumps(view))

    def test_board_labels_identify_one_mission_and_one_terminal(self):
        args = ["--mission", f"North={self.path}", "--terminal", "North=screen"]
        _, terminals = serve.parse_args(args)
        self.assertEqual(terminals, {"North": Path("screen")})
        for duplicate in (["--mission", f" North ={self.path}"], ["--terminal", "North=other"]):
            with self.subTest(duplicate=duplicate), redirect_stderr(io.StringIO()), self.assertRaises(SystemExit) as error:
                serve.parse_args(args + duplicate)
            self.assertEqual(error.exception.code, 2)

    def test_prompt_receipts_and_gate_results_are_scoped(self):
        first = dict(from_task="t1", mode="summary", dispatch=1, bytes=42)
        second = dict(first, mode="findings", dispatch=2)
        run = dict(self.run, status="DONE", report_present=True,
                   tasks=[self.task, dict(self.task, id="t2", deps=["t1"],
                                         handoffs=[dict(first, prompt="hidden"), second])])
        self.path.write_text(json.dumps(run))
        gates = self.path.parent / "gates/report.json"
        gates.parent.mkdir()
        gates.write_text(json.dumps(dict(overall_ok=True, gates=[
            dict(name="game tests", ok=True, command="hidden", notes="private")])))
        def view():
            return missions.collect(self.sources)["missions"][0]
        self.assertEqual(view()["tasks"][1]["handoffs"], [first, second])
        self.assertEqual(view()["gates"], dict(overall_ok=True, gates=[dict(name="game tests", ok=True)]))
        self.assertNotIn("hidden", json.dumps(view()))
        self.path.write_text(json.dumps(dict(run, status="PLAN")))
        self.assertNotIn("gates", view())
        for bad in [dict(bytes=-1), dict(bytes=True), dict(dispatch=0), dict(mode="private"),
                    dict(mode="omitted"), dict(from_task="t2"), dict(from_task="absent")]:
            run["tasks"][1]["handoffs"] = [dict(first, **bad)]
            self.path.write_text(json.dumps(run))
            self.assertEqual(missions.collect(self.sources), {"missions": []})

    def test_schedule_keeps_prior_workers_and_only_publishes_known_reasons(self):
        before = "claude-model#swarm-mis-001-clone-03"
        first = dict(from_agent=before, to_agent=before, reason="Planned owner", depth=1)
        changed = dict(first, to_agent=self.task["agent_id"], reason="Idle worker")

        def task(schedule, enabled=False):
            self.task["schedule"] = schedule
            self.path.write_text(json.dumps(self.run))
            return missions.collect(self.sources, enabled)["missions"][0]["tasks"][0]

        for enabled in (False, True):
            history = [dict(first, prompt="hidden"), dict(changed, notes="hidden")]
            self.assertEqual(task(history, enabled)["schedule"], [first, changed])
            for reason in ("Self-check", "Independent check", "Role correction"):
                decision = dict(changed, reason=reason)
                self.assertEqual(task([decision], enabled)["schedule"], [decision])
            unknown = dict(changed, reason="See /private/task")
            self.assertEqual(task([unknown], enabled)["schedule"], [dict(changed, reason="Assignment")])
            missing = changed.copy()
            del missing["reason"]
            self.assertEqual(task([missing], enabled)["schedule"], [dict(changed, reason="Assignment")])
            self.assertEqual(task([], enabled)["schedule"], [])
        for bad in [dict(depth=0), dict(depth=True), dict(depth=513), dict(from_agent="api_key"),
                    dict(from_agent="/private/input"), dict(to_agent=before), dict(reason=[])]:
            self.assertNotIn("schedule", task([first, dict(changed, **bad)]))
        for bad in [None, "private", [first, {}]]:
            self.assertNotIn("schedule", task(bad))

    def test_addressed_notes_match_the_original_line_only_when_opted_in(self):
        self.task.update(state="Done", output_present=True)
        path = self.path.parent / "tasks" / "t1" / "output.md"
        path.parent.mkdir(parents=True)
        head = "Ready Δ.\n"
        body = "Count ≤ 3."
        line = f"@t2 evidence: {body}\n"
        path.write_text(head + line + "@t2 note: Omitted.\n<SWARM_TASK_COMPLETE>")
        note = dict(kind="evidence", offset=len(head.encode()), bytes=len(body.encode()),
                    text="ignore unverified text")
        skipped = dict(kind="note", offset=len((head + line).encode()), bytes=0)
        receipt = dict(from_task="t1", mode="omitted", dispatch=1, bytes=0, mail=[note, skipped])
        self.run["tasks"].append(dict(self.task, id="t2", deps=["t1"], handoffs=[receipt]))

        def view(enabled):
            self.path.write_text(json.dumps(self.run))
            tasks = missions.collect(self.sources, enabled)["missions"][0]["tasks"]
            self.assertNotIn(body, tasks[0].get("excerpt", ""))
            self.assertNotIn("Omitted.", json.dumps(tasks))
            return tasks[1]["handoffs"][0]["mail"]

        meta = [dict(kind="evidence", bytes=note["bytes"]), dict(kind="note", bytes=0)]
        self.assertEqual(view(False), meta)
        self.assertEqual(view(True), [dict(meta[0], text=body), meta[1]])
        for replacement in (line.replace("t2", "t3"), line.replace("evidence", "risk"),
                            line.rstrip(), "\n" + line, line.replace(body, "short")):
            path.write_text(head + replacement)
            self.assertEqual(view(True), meta)
        path.write_text(head + "@t2 evidence: /private/example\n")
        note["bytes"] = len("/private/example")
        self.assertNotIn("text", view(True)[0])
        note["bytes"] = 2**53
        self.path.write_text(json.dumps(self.run))
        self.assertEqual(missions.collect(self.sources, True), {"missions": []})

    def test_aligned_mail_is_shown_only_to_the_recorded_recipient(self):
        text = "Summary.\n  @review.1   risk :Try frame 7.\n"
        raw = text.encode()
        meta = dict(kind="risk", bytes=len("Try frame 7."))
        note = dict(meta, offset=raw.index(b"@"))
        self.assertEqual(missions.excerpt(text), "Summary.")
        self.assertEqual(missions.task_mail([note], "review.1", raw),
                         [dict(meta, text="Try frame 7.")])
        for invalid in (raw.replace(b"  @", b"x @"), raw.replace(b"review.1", b"review.2"),
                        raw.replace(b"risk", b"note"), raw.rstrip()):
            self.assertEqual(missions.task_mail([note], "review.1", invalid), [meta])

    def test_saved_task_names_keep_distinct_previews(self):
        self.task.update(id="review.1", state="Done", output_present=True)
        directory = "task~" + "a" * 32
        other = dict(self.task, id="Review.1", evidence_dir=directory)
        self.run["tasks"].append(other)
        for folder, body in [("review.1", "First."), (directory, "Second.")]:
            path = self.path.parent / "tasks" / folder / "output.md"
            path.parent.mkdir(parents=True)
            path.write_text(body)
        self.path.write_text(json.dumps(self.run))
        view, = missions.collect(self.sources, True)["missions"]
        self.assertEqual([task["excerpt"] for task in view["tasks"]], ["First.", "Second."])
        self.assertNotIn(directory, json.dumps(view))

    def test_mail_lengths_match_unicode_trimmed_utf8(self):
        body = "Route Δ."
        note = {"kind": "risk", "bytes": len(body.encode()), "offset": 0}
        meta = {"kind": "risk", "bytes": note["bytes"]}
        for space in (" ", "\u00a0", "\u2009", "\u3000"):
            raw = f"@t2 risk: {space}{body}{space}\r\n".encode()
            self.assertEqual(missions.task_mail([note], "t2", raw), [dict(meta, text=body)])
        for invalid in (b"\x1c", b"\xff"):
            raw = b"@t2 risk: " + invalid + body.encode() + b"\n"
            self.assertEqual(missions.task_mail([note], "t2", raw), [meta])
        offer = {"kind": "offer", "bytes": 7, "offset": 0}
        self.assertEqual(missions.task_mail([offer], "t2", "@t2 offer: context\u00a0\n".encode()),
                         [{"kind": "offer", "bytes": 7}])

    def test_handoffs_do_not_replace_prose_or_publish_json_as_messages(self):
        data = {"type": "SWARM_ARTIFACTS", "task_id": "t1", "version": 1,
                "artifacts": {"notes": ['Internal } and "{"']}}
        payload = json.dumps(data, indent=2)
        mail = "@t2 risk: private last\r\n<SWARM_TASK_COMPLETE>"
        for block in (payload, f"```json\n{payload}\n```", f"~~~json\n{payload}\n~~~~",
                      f"``` Json\n{payload}\n```", f"```\n{payload}\n```",
                      '```json\n{"artifacts":{"notes":["internal"]}}\n```'):
            with self.subTest(block=block):
                before = f"Shared Δ\r\n@t2 note: private first\r\n{block}\r\n{mail}"
                after = f"  {block}\r\nShared Δ\r\n{mail}"
                self.assertEqual(missions.excerpt(before), "Shared Δ")
                self.assertEqual(missions.excerpt(after), "Shared Δ")
        self.assertEqual(missions.excerpt(payload + "\nShared Δ\nPrompt: hidden\nHidden"), "Shared Δ")
        for bad in ('{"artifacts":{}}', '{"example":true}', '```json\n{}\n```',
                    payload[:-1], payload + " trailing text", "```json\n" + payload,
                    '{"type":"swarm_artifacts","body":"' + ("x" * 8300) + '"}'):
            self.assertEqual(missions.excerpt(bad + "\nHidden"), "")

    def test_offers_accept_only_the_fixed_context_note(self):
        note = dict(kind="offer", offset=0, bytes=7)
        meta = dict(kind="offer", bytes=7)
        raw = b"@t2 offer: context\r\n"
        self.assertEqual(missions.task_mail([note], "t2", raw), [dict(meta, text="context")])
        self.assertEqual(missions.excerpt(raw.decode()), "")
        for stale in (b"", b"@t2 offer: agent01\n", b"@t2 offer:  context\n"):
            self.assertEqual(missions.task_mail([note], "t2", stale), [meta])
        with self.assertRaises(ValueError):
            missions.task_mail([dict(note, bytes=8)], "t2", raw)

    def test_long_task_mail_and_dispatch_history_keep_metadata_beyond_previews(self):
        self.task.update(state="Done", output_present=True)
        path = self.path.parent / "tasks" / "t1" / "output.md"
        path.parent.mkdir(parents=True)
        output, notes = bytearray(), []
        for i in range(20):
            body = (f"Check {i} Δ. " * (200 if i < 19 else 30000)).strip()
            notes.append(dict(kind="note", offset=len(output), bytes=len(body.encode())))
            output.extend(f"@t2 note: {body}\n".encode())
        path.write_bytes(output)
        histories = [dict(from_task="t1", dispatch=i, mode="full", bytes=12)
                     for i in range(65536, 65536 + 4100)]
        histories[-1]["mail"] = notes
        self.run["tasks"].append(dict(self.task, id="t2", deps=["t1"], handoffs=histories))
        self.path.write_text(json.dumps(self.run))
        for enabled in (False, True):
            rows = missions.collect(self.sources, enabled)["missions"][0]["tasks"]
            self.assertEqual(len(rows[1]["handoffs"]), len(histories))
            seen = rows[1]["handoffs"][-1]["mail"]
            self.assertEqual([item["bytes"] for item in seen], [note["bytes"] for note in notes])
            self.assertNotIn("text", seen[-1])
            if enabled:
                self.assertTrue(seen[18]["text"].startswith("Check 18 Δ."))
                self.assertEqual(len(seen[18]["text"]), 600)
            else:
                self.assertNotIn("text", seen[18])

    def test_spare_workers_exclude_the_planner_and_count_each_owner_once(self):
        log = self.path.parents[2] / "agents" / "runs" / "mis-001" / "run.json"
        log.parent.mkdir(parents=True)
        self.run["tasks"].extend([dict(self.task, id="t2", state="Done"),
                                  dict(self.task, id="t3", agent_id="artist")])
        plan = dict(mission_id="mis-001", at="t+1", agent_id="planner", channel="Agent",
                    kind="plan", turn={"outcome": "completed"}, text="Hidden plan")
        roster = ["planner", self.task["agent_id"], "artist", "free", "free"]

        def view(messages, enabled=True):
            log.write_text(json.dumps(dict(id="mis-001", assigned_agents=roster, messages=messages)))
            self.path.write_text(json.dumps(self.run))
            return missions.collect(self.sources, enabled)["missions"][0]

        self.assertNotIn("spare_workers", view([plan], False))
        self.assertNotIn("spare_workers", view([]))
        self.assertNotIn("spare_workers", view([dict(plan, mission_id="mis-002")]))
        data = view([plan])
        self.assertEqual((data["roster_count"], data["spare_workers"]), (4, 1))
        self.assertNotIn("planner", json.dumps(data))
        self.assertEqual(data["messages"], [])
        self.run["report_agent_id"] = "planner"
        self.assertEqual(view([])["spare_workers"], 1)
        self.assertNotIn("spare_workers", view([dict(plan, agent_id="free")]))
        roster[:] = roster[:3]
        self.assertEqual(view([])["spare_workers"], 0)
        roster.pop()
        self.assertNotIn("spare_workers", view([]))

    def test_saved_thread_keeps_all_visible_messages_in_order(self):
        log = self.path.parents[2] / "agents" / "runs" / "mis-001" / "run.json"
        log.parent.mkdir(parents=True)
        agent = self.task["agent_id"]
        records = [dict(mission_id="mis-001", at=f"t+{i}", agent_id=agent, channel="Agent",
                        turn={"outcome": "completed"}, text=f"Page {i}.") for i in range(520)]
        records.append(dict(records[-1], text="API_KEY=example"))
        log.write_text(json.dumps(dict(id="mis-001", assigned_agents=[agent], messages=records)))
        self.path.write_text(json.dumps(self.run))
        data = missions.collect(self.sources, True)["missions"][0]
        self.assertEqual([m["text"] for m in data["messages"]], [f"Page {i}." for i in range(520)])

    def test_claims_are_advisory_and_redact_agent_labels_and_paths(self):
        counts = dict(state="contested", support=1, against=1, stale=0, forwards=256, sources=["t1"])
        record = dict(counts, file="private/game.lua", claim="timer", methods=["lua", "api_key"],
                      example_failure="lua/boundary", text="private", verdict="verified")
        self.run.update(evidence=[record], proof_verdict="inconclusive")

        def view(enabled=False):
            self.path.write_text(json.dumps(self.run))
            return missions.collect(self.sources, enabled)["missions"][0]

        anonymous = view()["evidence"][0]
        label = anonymous.pop("claim")
        self.assertRegex(label, r"^Claim [0-9a-f]{8}$")
        self.assertEqual(anonymous, counts)
        record.update(against=0, state="supported")
        self.assertEqual(view()["evidence"][0]["claim"], label)
        record.update(against=1, state="contested")
        opt_in = view(True)
        self.assertEqual(opt_in["proof_verdict"], "inconclusive")
        self.assertEqual(opt_in["evidence"], [dict(counts, file="game.lua", claim="timer",
                                                   methods=["lua"], failure_case="boundary")])
        self.assertNotIn("private", json.dumps(opt_in))
        for bad in [dict(sources=["absent"]), dict(sources=["t1", "t1"]), dict(claim="x" * 65),
                    dict(state="supported"), dict(support=True), dict(stale=-1), dict(forwards=2**53),
                    dict(file="../source"), dict(file="/private/x"), dict(methods=["hello!"])]:
            self.run["evidence"] = [dict(record, **bad)]
            self.assertIsNone(view(True)["evidence"])
        for bad in [None, [record, record], [{}], "malformed"]:
            self.run["evidence"] = bad
            self.assertIsNone(view()["evidence"])
            self.assertEqual(view()["proof_verdict"], "inconclusive")

    def test_claim_totals_do_not_depend_on_task_or_note_limits(self):
        self.run["evidence"] = [dict(state="supported", claim=f"timer{i}", file="game.lua",
                                     support=1, against=0, stale=0, forwards=2**34,
                                     sources=["t1"], methods=["lua"]) for i in range(4100)]
        self.path.write_text(json.dumps(self.run))
        evidence = missions.collect(self.sources)["missions"][0]["evidence"]
        self.assertEqual(len(evidence), 4100)
        self.assertEqual(evidence[-1]["forwards"], 2**34)

    def test_corroboration_requires_distinct_checks_and_multiple_tasks(self):
        record = dict(state="supported", file="game.lua", claim="timer", methods=["lua"],
                      support=2, against=0, stale=1, forwards=20, sources=["t1", "t2"])

        def seen(**values):
            row = missions.evidence_summaries([dict(record, **values)], {"t1", "t2"}, False)[0]
            return row.get("corroborated", False)

        self.assertFalse(seen())
        self.assertFalse(seen(corroborated=True, sources=["t1"]))
        self.assertFalse(seen(corroborated=True, support=1))
        self.assertTrue(seen(corroborated=True))

    def test_aggregated_notes_never_publish_the_raw_line(self):
        note = dict(kind="evidence", offset=0, bytes=0, aggregated=True, text="private")
        raw = b"@t2 evidence: private\n"
        self.assertEqual(missions.task_mail([note], "t2", raw),
                         [dict(kind="evidence", bytes=0, aggregated=True)])
        for bad in [dict(bytes=7), dict(kind="note"), dict(aggregated=1)]:
            with self.assertRaises(ValueError):
                missions.task_mail([dict(note, **bad)], "t2", raw)

    def test_optional_and_reload(self):
        server = serve.ThreadingHTTPServer(("127.0.0.1", 0), serve.Board)
        self.addCleanup(server.server_close)
        thread = Thread(target=server.serve_forever, args=(0.02,))
        thread.start()
        self.addCleanup(thread.join)
        self.addCleanup(server.shutdown)

        def fetch():
            conn = HTTPConnection(*server.server_address, timeout=3)
            try:
                conn.request("GET", f"/missions.json?path={self.path}")
                response = conn.getresponse()
                self.assertEqual(response.status, 200)
                self.assertEqual(response.getheader("Cache-Control"), "no-store")
                return json.load(response)
            finally:
                conn.close()

        self.path.write_text(json.dumps(self.run))
        server.include_outputs = False
        server.terminals = {}
        server.missions = []
        self.assertEqual(fetch(), {"missions": []})
        server.missions = self.sources
        self.assertEqual(fetch(), {"missions": [dict(self.run, label="Polar Window", proof=None)]})
        self.task.update(state="Done", output_present=True)
        self.run.update(status="DONE", report_status="DONE")
        replacement = self.path.with_suffix(".tmp")
        replacement.write_text(json.dumps(self.run))
        replacement.replace(self.path)
        self.assertEqual(fetch(), {"missions": [dict(self.run, label="Polar Window", proof=None)]})

    def test_exact_fields_and_recorded_edges(self):
        tasks = [self.task, dict(self.task, id="t2", deps=["t1"], role=None),
                 dict(self.task, id="retry", deps=[])]
        run = dict(self.run, title="private mission prompt", workspace=str(self.path),
                   tasks=[dict(t, prompt="private", expected_artifacts=["private"],
                               output="private", blocked_on=["t2"]) for t in tasks])
        self.path.write_text(json.dumps(run))
        expected = dict(self.run, tasks=tasks, label="Polar Window", proof=None)
        self.assertEqual(missions.collect(self.sources), {"missions": [expected]})
        for title in ("/private/path", "api_key=private", "private\nprompt"):
            run["tasks"][0]["title"] = title
            self.path.write_text(json.dumps(run))
            self.assertNotIn("private", json.dumps(missions.collect(self.sources)))

    def test_invalid_or_unavailable_runs_are_isolated(self):
        other = self.path.parents[3] / "other" / missions.RUN
        other.parent.mkdir(parents=True)
        other.write_text(json.dumps(self.run))
        self.sources.append(missions.source(f"Other={other}"))
        expected = {"missions": [dict(self.run, label="Other", proof=None)]}
        self.assertEqual(missions.collect(self.sources), expected)
        self.path.symlink_to(other)
        self.assertEqual(missions.collect(self.sources), expected)
        self.path.unlink()
        for body in (b"{", b"[]", b"\xff", b"{}"):
            self.path.write_bytes(body)
            self.assertEqual(missions.collect(self.sources), expected)
        self.path.write_bytes(json.dumps(self.run).encode().ljust(missions.MAX_BYTES + 1))
        result = missions.collect(self.sources)
        self.assertEqual(result["missions"], expected["missions"])
        self.assertIn("Polar Window", result["errors"][0])
        self.assertIn("--max-run-mib", result["errors"][0])
        for bad in (dict(deps=["unrecorded"]), dict(writes="false"), dict(agent_id={})):
            self.path.write_text(json.dumps(dict(self.run, tasks=[dict(self.task, **bad)])))
            self.assertEqual(missions.collect(self.sources), expected)

    def test_raising_run_limit_preserves_validation_and_separate_log_limits(self):
        self.assertEqual(serve.parse_args([])[0].max_run_mib, 8)
        for value in ("0", "-1", "1.5", "9" * 24):
            with self.subTest(value=value), redirect_stderr(io.StringIO()), self.assertRaises(SystemExit):
                serve.parse_args(["--max-run-mib", value])
        flags, _ = serve.parse_args(["--max-run-mib", "9"])
        def padded(obj, size=missions.MAX_BYTES + 1):
            return json.dumps(obj).encode().ljust(size)
        self.path.write_bytes(padded(dict(self.run, tasks=[dict(self.task, writes="no")])))
        self.assertEqual(missions.collect(self.sources, True, flags.max_run_mib), {"missions": []})
        self.path.write_bytes(padded(self.run))
        log = self.path.parents[2] / "agents/runs/mis-001/run.json"
        log.parent.mkdir(parents=True)
        log.write_bytes(padded(dict(id="mis-001", assigned_agents=["agent"], messages=[])))
        gate = self.path.parent / "gates/report.json"
        gate.parent.mkdir()
        gate.write_bytes(padded({}, missions.MAX_GATE_BYTES + 1))
        with self.assertRaises(ValueError):
            missions.read_json(self.path, "gates", "report.json", max_run_mib=flags.max_run_mib)
        result = missions.collect(self.sources, True, flags.max_run_mib)
        self.assertNotIn("errors", result)
        self.assertIsNone(result["missions"][0]["roster_count"])
        self.assertEqual(result["missions"][0]["tasks"], [dict(self.task, excerpt="")])

    def test_active_mission_progress(self):
        path = self.path.parent.parent / "mis-2048" / "run.json"
        path.parent.mkdir()
        run = dict(self.run, id="mis-2048", status="EXEC 1/30")
        path.write_text(json.dumps(run))
        views = missions.collect([missions.source(f"Active={path}")])
        self.assertEqual(views["missions"], [dict(run, label="Active", proof=None)])

    def test_proof_details_require_a_matching_recorded_verdict(self):
        path = self.path.parent / "gates" / "proof.json"
        path.parent.mkdir()
        assertion = dict(property="main.assertion.1", status="SUCCESS", harness_assertion=True)
        checks = [dict(assertion, property="private/path"),
                  dict(assertion, location="/private", description="private", witness=["private"])]
        report = dict(verdict="verified", checker="CBMC 6.11.0 (revision)", unwind=16,
                      checks=checks, harness="private", inputs_blake3={"private": "private"})
        path.write_text(json.dumps(report))

        def view():
            self.path.write_text(json.dumps(self.run))
            return missions.collect(self.sources)["missions"][0]

        self.run.update(proof_required=True)
        self.assertTrue(view()["proof_required"])
        self.assertIsNone(view()["proof"])
        self.run.update(proof_verdict="verified")
        self.assertEqual(view()["proof"], dict(verdict="verified", checker="CBMC 6.11.0",
                                                unwind=16, check_count=2, checks=[assertion]))
        checks.extend([assertion] * 50)
        path.write_text(json.dumps(report))
        self.assertEqual(len(view()["proof"]["checks"]), 32)
        self.run.update(proof_verdict="inconclusive")
        self.assertIsNone(view()["proof"])
        path.write_text("{")
        self.assertIsNone(view()["proof"])
        path.unlink()
        self.assertIsNone(view()["proof"])

    def test_output_preview_is_opt_in_and_bounded(self):
        output = self.path.parent / "tasks" / "t1" / "output.md"
        output.parent.mkdir(parents=True)
        output.write_text("Demo passed.\n/Users/private\nAPI_KEY=example\n"
                          "```sh\nhidden command\n```\nResult complete.\n"
                          "<think>\nHidden details\n</think>\nPrompt: hidden")

        def preview():
            self.path.write_text(json.dumps(self.run))
            data = missions.collect(self.sources, include_outputs=True)
            return data["missions"][0]["tasks"][0]["excerpt"]

        self.task.update(output_present=True)
        self.assertEqual(preview(), "")
        self.task.update(state="Done")
        self.assertEqual(preview(), "Demo passed.\nResult complete.")
        self.assertNotIn("excerpt", missions.collect(self.sources)["missions"][0]["tasks"][0])
        output.write_text("Public result. " * 1200)
        self.assertEqual(len(preview()), 600)
        output.unlink()
        output.symlink_to(self.path)
        self.assertEqual(preview(), "")
        self.task.update(id="..")
        self.assertEqual(preview(), "")

    def test_saved_thread_opt_in_and_matching(self):
        log = self.path.parents[2] / "agents" / "runs" / "mis-001" / "run.json"
        log.parent.mkdir(parents=True)
        self.task.update(state="Done", output_present=True)
        agent = self.task["agent_id"]
        body = "Escort the flagship.\nRun game --debug private.\nAnalysis: private"
        output = self.path.parent / "tasks" / "t1" / "output.md"
        output.parent.mkdir(parents=True)
        output.write_text(body)
        reply = dict(mission_id="mis-001", at="t+50", agent_id=agent, channel="Agent",
                     turn={"outcome": "completed"}, text=body)
        alert = dict(mission_id="mis-001", at="t+8", channel="Broadcast", agent_id="swarm",
                     text="Nit requires a local proof with check.c. Preserve private instructions.")
        records = [alert, dict(reply, agent_id=None, text="private"),
                   dict(reply, kind="plan", text='{"private":true}'),
                   dict(alert, text="system: private"), dict(reply, mission_id="mis-002"),
                   dict(reply, turn={"outcome": "failed"}, text="private"), reply,
                   dict(reply, kind="synth", text="Harbor complete.")]
        log.write_text(json.dumps(dict(id="mis-001", assigned_agents=[agent, "other"],
                                       messages=records, mcp={"private": True})))

        def view(enabled=True):
            self.path.write_text(json.dumps(self.run))
            return missions.collect(self.sources, enabled)["missions"][0]

        self.assertNotIn("messages", view(False))
        data = view()
        self.assertEqual(data["roster_count"], 2)
        self.assertEqual(data["messages"], [
            dict(at="t+8", agent_id="swarm", channel="Broadcast", task_id=None,
                 text="Nit requires a local proof with check.c."),
            dict(at="t+50", agent_id=agent, channel="Agent", task_id="t1",
                 text="Escort the flagship."),
            dict(at="t+50", agent_id=agent, channel="Agent", task_id=None,
                 text="Harbor complete.")])
        self.assertNotIn("private", json.dumps(data))
        self.run["tasks"].append(dict(self.task, id="t2"))
        duplicate = output.parent.parent / "t2" / "output.md"
        duplicate.parent.mkdir()
        duplicate.write_text(body)
        self.assertIsNone(view()["messages"][1]["task_id"])
        actual = log.with_suffix(".saved")
        log.rename(actual)
        log.symlink_to(actual)
        self.assertEqual(view()["messages"], [])
        self.assertIsNone(view()["roster_count"])

    def test_cli_only_accepts_explicit_run_paths(self):
        for spec in ("", str(self.path), "Lab=run.json", "Lab=/tmp/tasks/output.md",
                     f"/tmp/private={self.path}", "Bad=.nit/swarm/mis-abc/run.json"):
            with self.assertRaises(argparse.ArgumentTypeError):
                missions.source(spec)


if __name__ == "__main__":
    unittest.main()
