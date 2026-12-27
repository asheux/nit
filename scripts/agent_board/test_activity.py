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
