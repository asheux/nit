"""Run with python3 -m unittest scripts.agent_board.test_missions."""
import argparse
import json
import tempfile
import unittest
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
        note["bytes"] = 513
        self.path.write_text(json.dumps(self.run))
        self.assertEqual(missions.collect(self.sources, True), {"missions": []})

    def test_saved_thread_keeps_latest_visible_messages_in_order(self):
        log = self.path.parents[2] / "agents" / "runs" / "mis-001" / "run.json"
        log.parent.mkdir(parents=True)
        agent = self.task["agent_id"]
        records = [dict(mission_id="mis-001", at=f"t+{i}", agent_id=agent, channel="Agent",
                        turn={"outcome": "completed"}, text=f"Page {i}.") for i in range(520)]
        records.append(dict(records[-1], text="API_KEY=example"))
        log.write_text(json.dumps(dict(id="mis-001", assigned_agents=[agent], messages=records)))
        self.path.write_text(json.dumps(self.run))
        data = missions.collect(self.sources, True)["missions"][0]
        self.assertEqual([m["text"] for m in data["messages"]], [f"Page {i}." for i in range(8, 520)])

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
        for body in (b"{", b"[]", b"\xff", b"{}",
                     json.dumps(self.run).encode() + b" " * missions.MAX_BYTES):
            self.path.write_bytes(body)
            self.assertEqual(missions.collect(self.sources), expected)
        for bad in (dict(deps=["unrecorded"]), dict(writes="false"), dict(agent_id={})):
            self.path.write_text(json.dumps(dict(self.run, tasks=[dict(self.task, **bad)])))
            self.assertEqual(missions.collect(self.sources), expected)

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
