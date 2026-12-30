"""Offline tests against a loopback server with disposable mission fixtures."""
import json
import os
import tempfile
import unittest
from http.client import HTTPConnection
from pathlib import Path
from threading import Thread
from unittest.mock import patch

if __package__:
    from . import missions, serve, stream
else:
    import missions
    import serve
    import stream


class StreamTests(unittest.TestCase):
    def setUp(self):
        temp = tempfile.TemporaryDirectory()
        self.addCleanup(temp.cleanup)
        self.root = Path(temp.name)
        self.path = self.root / missions.RUN
        self.screen = self.root / "screen.txt"
        self.run = dict(id="mis-001", status="PLAN", template="lab", gate_selection="auto:none",
                        proof_required=True, proof_verdict=None, report_status=None, tasks=[])
        self.save(self.path, self.run)
        self.server = serve.ThreadingHTTPServer(("127.0.0.1", 0), serve.Board)
        self.server.missions = [missions.source(f"Harbor={self.path}")]
        self.server.include_outputs = True
        self.server.terminals = {"Harbor": self.screen}
        self.server.publisher = stream.Publisher(self.server, tick=.02, refresh=5, pulse=.16)
        self.publisher = self.server.publisher
        self.addCleanup(self.server.server_close)
        thread = Thread(target=self.server.serve_forever, args=(.02,))
        thread.start()
        self.addCleanup(thread.join)
        self.addCleanup(self.server.shutdown)
        self.addCleanup(self.wait_idle)

    def wait_idle(self):
        with self.publisher.changed:
            self.assertTrue(self.publisher.changed.wait_for(
                lambda: self.publisher.worker is None and not self.publisher.clients, timeout=2))

    def save(self, path, data):
        path.parent.mkdir(parents=True, exist_ok=True)
        tmp = path.with_suffix(".new")
        tmp.write_text(json.dumps(data))
        tmp.replace(path)

    def connect(self, endpoint="/events"):
        conn = HTTPConnection(*self.server.server_address, timeout=2)
        self.addCleanup(conn.close)
        conn.request("GET", endpoint)
        response = conn.getresponse()
        self.addCleanup(response.close)
        self.assertEqual(response.status, 200)
        self.assertEqual(response.getheader("Cache-Control"), "no-store")
        if endpoint == "/events":
            self.assertEqual(response.headers.get_content_type(), "text/event-stream")
        return response

    def receive(self, response, expected="message"):
        for _ in range(6):
            line = response.readline()
            kind = "message"
            if line.startswith(b"event: "):
                kind = line[7:].strip().decode()
                line = response.readline()
            self.assertTrue(line.startswith(b"data: "))
            self.assertEqual(response.readline(), b"\n")
            self.assertNotIn(b"private", line)
            self.assertNotIn(str(self.root).encode(), line)
            data = json.loads(line[6:])
            if kind == "pulse" and expected != kind:
                self.assertEqual(data, {})
                continue
            self.assertEqual(kind, expected)
            return data
        self.fail(f"no {expected} event")

    def test_oversized_mission_notice_and_recovery(self):
        self.server.max_run_mib = 9
        allowed = json.dumps(self.run).encode().ljust(9 * missions.MIB)
        self.path.write_bytes(allowed + b" ")
        expected = json.load(self.connect("/missions.json"))
        self.assertEqual(expected["missions"], [])
        self.assertIn("9 MiB", expected["errors"][0])
        events = self.connect()
        self.assertEqual(self.receive(events), expected)
        tmp = self.path.with_suffix(".new")
        tmp.write_bytes(allowed)
        tmp.replace(self.path)
        restored = self.receive(events)
        self.assertNotIn("errors", restored)
        self.assertEqual(restored["missions"][0]["label"], "Harbor")
        self.assertEqual(restored, json.load(self.connect("/missions.json")))

    def test_one_shared_reader_terminal_deltas_and_reconnect(self):
        self.screen.write_text("private\n2 agents active Heartbeat 1.5s\nmis-001")
        expected = json.load(self.connect("/missions.json"))
        self.assertIsNone(self.publisher.worker)
        with patch.object(missions, "collect", wraps=missions.collect) as collect:
            first = self.connect()
            self.assertEqual(self.receive(first), expected)
            second = self.connect()
            self.assertEqual(self.receive(second), expected)
            self.assertEqual(self.receive(first, "pulse"), {})
            self.assertEqual(collect.call_count, 1)
            os.utime(self.screen, (1, 1))
            for response in (first, second):
                self.assertEqual(self.receive(response, "terminal"), dict(label="Harbor", terminal=None))
            self.screen.write_text("private\nAgents idle\nmis-001")
            delta = self.receive(first, "terminal")
            self.assertEqual(delta["terminal"]["active"], 0)
            self.assertEqual(self.receive(second, "terminal"), delta)
            self.assertEqual(collect.call_count, 1)
            self.run.update(status="EXEC 0/2")
            self.save(self.path, self.run)
            changed = self.receive(first)
            self.assertEqual(changed, self.receive(second))
            self.assertEqual(changed["missions"][0]["status"], "EXEC 0/2")
            self.assertEqual(changed["missions"][0]["terminal"], delta["terminal"])
            self.assertEqual(collect.call_count, 2)
            first.close()
            second.close()
            self.wait_idle()
            self.assertEqual(self.receive(self.connect()), changed)
            self.assertEqual(collect.call_count, 3)

    def test_agent_log_and_missing_run(self):
        response = self.connect()
        self.assertIsNone(self.receive(response)["missions"][0]["roster_count"])
        log = self.root / ".nit/agents/runs/mis-001/run.json"
        self.save(log, dict(id="mis-001", assigned_agents=["one", "two"], messages=[]))
        self.assertEqual(self.receive(response)["missions"][0]["roster_count"], 2)
        self.path.unlink()
        self.assertEqual(self.receive(response), {"missions": []})

    def test_assignment_update_alone_reaches_the_live_view(self):
        task = dict(id="test", agent_id="claude-2", role="test", title="Test the timer", state="Running",
                    deps=[], output_present=False, writes=False)
        self.run.update(status="EXEC 0/1", tasks=[task])
        self.save(self.path, self.run)
        response = self.connect()
        self.assertNotIn("schedule", self.receive(response)["missions"][0]["tasks"][0])
        decision = dict(from_agent="gpt-1", to_agent="claude-2", reason="Independent review", depth=1)
        task["schedule"] = [dict(decision, prompt="private")]
        self.save(self.path, self.run)
        self.assertEqual(self.receive(response)["missions"][0]["tasks"][0]["schedule"], [decision])

    def test_evidence_only_updates_preserve_verdict(self):
        claim = dict(claim="timer", file="private/game.py", methods=["py"], sources=["t1"],
                     support=1, against=0, forwards=100, stale=0, state="supported")
        task = dict(id="t1", agent_id="worker", role="test", title="Timer", state="Done",
                    deps=[], output_present=True, writes=False)
        self.run.update(status="EXEC 1/1", tasks=[task], evidence=[claim], proof_verdict="inconclusive")
        self.save(self.path, self.run)
        response = self.connect()
        self.assertEqual(self.receive(response)["missions"][0]["evidence"][0]["state"], "supported")
        for state, support, against, stale in [("contested", 1, 1, 0), ("refuted", 0, 1, 1),
                                               ("unresolved", 0, 0, 2)]:
            claim.update(state=state, support=support, against=against, stale=stale)
            self.save(self.path, self.run)
            live = self.receive(response)["missions"][0]
            self.assertEqual(live["evidence"], [dict(claim, file="game.py")])
            self.assertEqual(live["proof_verdict"], "inconclusive")

    def test_fallback_for_files_outside_primary_stamps(self):
        self.publisher.refresh = .08
        self.run["proof_verdict"] = "verified"
        self.save(self.path, self.run)
        response = self.connect()
        self.assertIsNone(self.receive(response)["missions"][0]["proof"])
        self.save(self.path.parent / "gates/proof.json",
                  dict(verdict="verified", checker="CBMC", unwind=16, checks=[]))
        self.assertEqual(self.receive(response)["missions"][0]["proof"]["unwind"], 16)
        self.assertEqual(self.receive(response, "pulse"), {})


if __name__ == "__main__":
    unittest.main()
