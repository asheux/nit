import os
import tempfile
import time
import unittest
from pathlib import Path

if __package__:
    from . import activity
else:
    import activity


class ActivityTests(unittest.TestCase):
    def test_callsigns_match_live_debug_and_narrow_rows_without_exposing_titles(self):
        def worker(number, name):
            return dict(id=str(number), agent_id=f"alpha#swarm-mis-001-clone-{number:02}",
                        callsign=name, state="Running")

        mission = dict(id="mis-001", tasks=[
            worker(1, "Kestrel"), worker(92, "Arctic Kite"), worker(9000, "Arctic Kite 3")])
        screen = ("nit\n3 agents active\n│mission=mis-001  ctx=98%\n"
                  "│╭─●  Kestrel · alpha · Private title ──── 1m18s  ─╮ │\n"
                  "│  ●  Arctic Kite          9s │\n"
                  "│ Arctic Kite 3 · alpha    5s  0s  3s │\n"
                  "Agent alpha#swarm-mis-001-clone-92 Approval required Allow once")
        data = activity.parse(screen, mission)
        self.assertEqual(data["workers"], [
            dict(id="1", elapsed="1m18s", waiting=False, output_age=None),
            dict(id="92", elapsed="9s", waiting=True, output_age=None),
            dict(id="9000", elapsed="5s", waiting=False, output_age="3s")])
        self.assertNotIn("Private", str(data))
        # A real model can share a name, or two screen rows can name the
        # same worker. In either case the clock is no longer attributable.
        mission["tasks"].append(dict(id="base", agent_id="kestrel", state="Running"))
        duplicate = screen + "\n│ alpha#clone-9000   8s  1s  0s │"
        self.assertEqual(activity.parse(duplicate, mission)["workers"], data["workers"][1:2])

    def test_framed_progress_tracks_elapsed_without_parsing_the_message(self):
        mission = dict(id="mis-001", tasks=[
            dict(id="one", agent_id="alpha#swarm-mis-001-clone-01", state="Running"),
            dict(id="two", agent_id="alpha#swarm-mis-001-clone-02", state="Running"),
            dict(id="three", agent_id="beta", state="Running")])
        screen = ("nit\n3 agents active\n│mission=mis-001  ctx=98%\n"
                  "│╭─●  alpha #01 ────────────────── 1m18s  ─╮ │\n"
                  "││ │  Research the earlier 5s delay        │ │\n"
                  "││ ╰─ Private commentary.                  │ │\n"
                  "│╰─────────────────────────────────────────╯ │\n"
                  "│╭─●  alpha #02 · Wait  23s  1h02m  ─╮ │\n"
                  "│╭─●  beta · Time inside title  9s ──────\n"
                  "│╭─!  beta ─────── No heartbeat · 8s  ─╮ │\n")
        data = activity.parse(screen, mission)
        self.assertEqual(data["workers"], [
            dict(id="one", elapsed="1m18s", waiting=False, output_age=None),
            dict(id="two", elapsed="1h02m", waiting=False, output_age=None)])
        self.assertNotIn("Private", str(data))
        # Do not assign the wrong time when an old and a new row coexist.
        ambiguous = screen + "│  ●  alpha #01                 6s │\n"
        self.assertEqual(activity.parse(ambiguous, mission)["workers"], data["workers"][1:])

    def test_live_roster_maps_only_unambiguous_running_rows(self):
        mission = dict(id="mis-001", tasks=[
            dict(id="a", agent_id="alpha", state="Running"),
            dict(id="b", agent_id="alpha#swarm-mis-001-clone-03", state="Running"),
            dict(id="c", agent_id="beta", state="Running")])
        screen = ("nit\n3 agents active\n│mission=mis-001  ctx=98%\n"
                  "│  ●  Review lead/alpha · Inspect private file  2m05s │\n"
                  "│  ●  alpha #03                       9s │\n"
                  "│     Compare two calculations            │\n"
                  "│  ○  beta                         Queued │\n"
                  "│  !  beta             No heartbeat · 12s │\n"
                  "│  ●  beta…                           7s │\n")
        data = activity.parse(screen, mission)
        self.assertEqual(data["workers"], [
            dict(id="a", elapsed="2m05s", waiting=False, output_age=None),
            dict(id="b", elapsed="9s", waiting=False, output_age=None)])
        self.assertNotIn("private", str(data))

    def test_large_roster_timings_match_only_complete_unique_rows(self):
        tasks = [dict(id=f"t{i}", agent_id=f"gpt#swarm-mis-001-clone-{i}", state="Running")
                 for i in range(3000)]
        tasks.append(dict(id="writer", agent_id="claude", state="Running"))
        mission = dict(id="mis-001", tasks=tasks)
        screen = ("nit\n3001 agents active\n│mission=mis-001  ctx=98%\n"
                  "│gpt#clone-1   3s  0s  1s\n│gpt#clone-1  7s  0s  2s\n"
                  "│gpt#clone-2 \n23s  0s  3s\n│gpt#clone-3  --  --  --\n"
                  "│ gpt#clone-2999  1h02m  0s  6s │\n┃ Write/Claude  2m05s  1s  -- ┃")
        expected = [dict(id="t2999", elapsed="1h02m", output_age="6s", waiting=False),
                    dict(id="writer", elapsed="2m05s", output_age="--", waiting=False)]
        self.assertEqual(activity.parse(screen, mission)["workers"], expected)
        tasks.append(dict(id="alias", agent_id="gpt#clone-2999", state="Running"))
        self.assertEqual(activity.parse(screen, mission)["workers"], expected[1:])

    def test_one_worker_does_not_put_its_whole_queue_on_hold(self):
        screen = ("nit\n1 agent active\n│mission=mis-001     ctx=98%\n"
                  "│worker  16s  1s  3s\nAgent worker Approval required Allow once")
        running = dict(id="r", agent_id="worker", state="Running")
        queued = dict(id="q", agent_id="worker", state="Queued")
        expected = dict(id="r", elapsed="16s", output_age="3s", waiting=True)
        for tasks in ([queued, running], [running, queued]):
            view = activity.parse(screen, dict(id="mis-001", tasks=tasks))
            self.assertEqual(view["workers"], [expected])
        for state in ("Queued", "Running"):
            tasks = [dict(queued, state=state), dict(running, state=state)]
            view = activity.parse(screen, dict(id="mis-001", tasks=tasks))
            self.assertTrue(view["approval"])
            self.assertEqual(view["workers"], [])

    def test_another_mission_mentioned_in_the_thread_is_not_the_active_one(self):
        screen = ("nit\n1 agent active\n│mission=mis-001     ctx=98%\n"
                  "│worker  16s  1s  3s\nCheck mis-002 and mis-003 too")
        task = dict(id="r", agent_id="worker", state="Running")
        self.assertIsNotNone(activity.parse(screen, dict(id="mis-001", tasks=[task])))
        for mid in ("mis-002", "mis-003"):
            self.assertIsNone(activity.parse(screen, dict(id=mid, tasks=[task])))
        self.assertIsNone(activity.parse(screen.replace("=mis-001", "=--"),
                                         dict(id="mis-002", tasks=[task])))

    def test_approval_is_for_exact_agent_and_mission_only(self):
        parent = "gpt-fixture"
        clone = parent + "#swarm-mis-012-clone-01"
        m = dict(id="mis-012", tasks=[
            dict(id="base", agent_id=parent, state="Queued"),
            dict(id="clone", agent_id=clone, state="Running")])

        def status(agent, mission="mis-012", label="Allow for turn"):
            return activity.parse(
                "nit\n1 agent active\nmission=mis-012\n│ Agent Chat │\n"
                "╭─ Approval required ─╮\n│ Action   Run a command │\n"
                f"│ Agent    Codex · {agent}   │\n│ Mission  {mission} │\n"
                f"│ Ctrl+Y  {label}   Ctrl+N  Deny │\n", m)

        for label in ("Allow once", "Allow for turn", "Allow for turn (locked)"):
            data = status(clone, label=label)
            self.assertTrue(data["approval"])
            self.assertEqual(data["workers"], [
                dict(id="clone", elapsed=None, output_age=None, waiting=True)])
        self.assertEqual(status(parent)["workers"][0]["id"], "base")
        for other in ("mis-013", "Direct chat"):
            self.assertFalse(status(clone, other)["approval"])
            self.assertEqual(status(clone, other)["workers"], [])
        for uncertain in (parent + "…", clone + "0", parent + " extra"):
            self.assertEqual(status(uncertain)["workers"], [])

    def test_only_live_recognized_fields_from_the_expected_mission(self):
        agent = "gpt-6.3-astra#swarm-mis-012-clone-04"
        m = dict(status="EXEC 0/1", id="mis-012",
                 tasks=[dict(id="review", agent_id=agent, state="Queued")])
        screen = ("nit\n1 agent active  Heartbeat 1.5s\nmission=mis-012\n"
                  "│gpt-6.3-astra#clone-04  16s  1s  3s\n"
                  "Mission edits reported in 2 files\n↳ Editing private.txt\n"
                  f"Agent {agent} Approval required Allow once\nconfidential")
        with tempfile.TemporaryDirectory() as root:
            path = Path(root) / "screen"
            path.write_text(screen)
            self.assertEqual(activity.read_status(path, m), dict(
                active=1, heartbeat="1.5s", action="Editing", edits=2, approval=True,
                workers=[dict(id="review", elapsed="16s", output_age="3s", waiting=True)]))
            self.assertIsNone(activity.read_status(path, dict(m, status="DONE")))
            self.assertIsNone(activity.read_status(path, dict(m, id="mis-01")))
            link = path.with_name("link")
            link.symlink_to(path)
            self.assertIsNone(activity.read_status(link, m))
            old = time.time() - 20
            os.utime(path, (old, old))
            self.assertIsNone(activity.read_status(path, m))
