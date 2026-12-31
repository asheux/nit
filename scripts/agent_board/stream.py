"""Local event stream for the agent board. One reader serves all open tabs.

Every connection starts with a complete view. Subscribers compare the latest
view to the last one they sent, so a slow browser never accumulates a backlog.
"""
import json
import threading
import time

if __package__:
    from . import activity, missions
else:
    import activity, missions


def terminals(server, views):
    return {m["label"]: activity.read_status(server.terminals[m["label"]], m)
            for m in views["missions"] if m["label"] in server.terminals}


def collect(server):
    return missions.collect(server.missions, server.include_outputs,
                            getattr(server, "max_run_mib", missions.DEFAULT_RUN_MIB))


def combined(views, screens):
    return {**views, "missions": [dict(m, terminal=screens[m["label"]]) if m["label"] in screens else m
                                  for m in views["missions"]]}


def stamp(path):
    try:
        info = path.lstat()
        return info.st_ino, info.st_mtime_ns, info.st_size
    except OSError:
        return None


def event(data, name=None):
    header = f"event: {name}\n" if name else ""
    return (header + "data: " + json.dumps(data, separators=(",", ":")) + "\n\n").encode()


class Publisher:
    def __init__(self, server, tick=0.25, refresh=3, pulse=5):
        self.server = server
        self.tick, self.refresh, self.pulse = tick, refresh, pulse
        self.changed = threading.Condition()
        self.clients = 0
        self.worker = None
        self.latest = None

    def _run(self):
        paths = [path for _, path in self.server.missions]
        if self.server.include_outputs:
            paths += [p.parents[2] / "agents" / "runs" / p.parent.name / "run.json" for p in paths]
        previous = views = None
        refresh_at = 0
        try:
            while True:
                now = time.monotonic()
                stamps = [stamp(p) for p in paths]
                if previous != stamps or now >= refresh_at:
                    updated = collect(self.server)
                    if updated != views:
                        views = updated
                    previous, refresh_at = stamps, now + self.refresh
                screens = terminals(self.server, views)
                with self.changed:
                    self.latest = (views, screens)
                    self.changed.notify_all()
                    if self.changed.wait_for(lambda: self.clients == 0, self.tick):
                        return
        finally:
            with self.changed:
                self.worker = self.latest = None
                self.changed.notify_all()

    def events(self, disconnected):
        with self.changed:
            # Let the last subscriber's reader finish before a rapid reconnect.
            self.changed.wait_for(lambda: self.clients or self.worker is None)
            self.clients += 1
            if self.worker is None:
                self.worker = threading.Thread(target=self._run, daemon=True)
                self.worker.start()
        last = None
        pulse_at = time.monotonic() + self.pulse
        try:
            while True:
                with self.changed:
                    self.changed.wait_for(lambda: self.latest is not last or self.worker is None)
                    current = self.latest
                if current is None or disconnected():
                    return
                views, screens = current
                if last is None or views is not last[0]:
                    yield event(combined(views, screens))
                else:
                    for label, value in screens.items():
                        if last[1].get(label) != value:
                            yield event(dict(label=label, terminal=value), "terminal")
                last = current
                if time.monotonic() >= pulse_at:
                    yield event({}, "pulse")
                    pulse_at = time.monotonic() + self.pulse
        finally:
            with self.changed:
                self.clients -= 1
                self.changed.notify_all()
