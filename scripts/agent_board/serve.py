"""Run nit's local agent board simulation and serve its replay on loopback."""
import argparse
import json
import select
import subprocess
import sys
import tempfile
from contextlib import closing
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from pathlib import Path

if __package__:
    from . import missions, stream
else:
    import missions, stream

STATIC = {"/": "text/html", "/board.css": "text/css", "/board.js": "text/javascript",
          "/graph.js": "text/javascript", "/live.js": "text/javascript"}

HERE = Path(__file__).resolve().parent
ROOT = HERE.parents[1]
# Frames in the sample game. Run both implementations through the same named assertion.
COOLDOWNS = {"Movement": ("dash", 18), "Combat": ("parry", 12),
             "Magic": ("spell", 24), "Archery": ("volley", 30)}


def check(nit, folder, team, name, frames):
    harness = f"""unsigned nondet_uint(void);
unsigned {name}(unsigned remaining);

int main(void) {{
    unsigned remaining = nondet_uint();
    __CPROVER_assume(remaining <= {frames}u);
    unsigned next = {name}(remaining);
    __CPROVER_assert(next == (remaining ? remaining - 1u : 0u),
                     "{name} cooldown steps toward zero and stays there (0..{frames})");
}}
"""
    def impl(body):
        return f"unsigned {name}(unsigned remaining) {{\n    return {body};\n}}\n"

    source = f"{name}.c"
    files = {"check.c": harness, source: impl("remaining == 0u ? 0u : remaining - 1u"),
             "before.c": impl("remaining - 1u")}
    for file, content in files.items():
        (folder / file).write_text(content)
    args = ["verify", "check.c", source, "--reject", "before.c", "--property",
            "main.assertion.1", "--unwind", "16", "--json"]
    report = json.loads(subprocess.check_output([nit, *args], cwd=folder, timeout=75))
    if (report["verdict"] != "verified" or report["candidate"]["verdict"] != "verified"
            or report["control"]["verdict"] != "counterexample"):
        raise ValueError(f"{team}: unexpected verification result")
    if report["property"] != "main.assertion.1":
        raise ValueError(f"{team}: unexpected property")
    return dict(team=team, path=source, files=files, report=report, frames=frames,
                command="nit " + " ".join(args))


def simulate(nit, example, with_proofs):
    with tempfile.TemporaryDirectory(prefix="nit-board-") as root:
        folder = Path(root)
        proofs, args = [], [example]
        if with_proofs:
            proofs = [check(nit, folder, t, *v) for t, v in COOLDOWNS.items()]
            path = folder / "proofs.json"
            path.write_text(json.dumps(proofs))
            args.extend(["--proofs", path])
        data = subprocess.check_output(args, cwd=folder, timeout=60)
    roster, *events, final = map(json.loads, data.splitlines())
    return dict(**roster, events=events, **final, proofs=proofs)


class Board(BaseHTTPRequestHandler):
    def send_events(self):
        self.close_connection = True
        self.connection.settimeout(10)
        self.send_response(200)
        self.send_header("Content-Type", "text/event-stream; charset=utf-8")
        self.send_header("Cache-Control", "no-store")
        self.send_header("X-Accel-Buffering", "no")
        self.end_headers()

        def disconnected():
            return bool(select.select([self.connection], [], [], 0)[0])

        try:
            with closing(self.server.publisher.events(disconnected)) as events:
                for packet in events:
                    self.wfile.write(packet)
                    self.wfile.flush()
        except OSError:
            pass  # The browser closed the stream or stopped reading.

    def do_GET(self):
        path = self.path.partition("?")[0]
        if path == "/run.json":
            payload, mime = self.server.replay, "application/json"
        elif path == "/missions.json":
            views = stream.collect(self.server)
            screens = stream.terminals(self.server, views)
            payload = json.dumps(stream.combined(views, screens)).encode()
            mime = "application/json"
        elif path == "/events":
            return self.send_events()
        elif path in STATIC:
            mime = STATIC[path]
            payload = (HERE / (path[1:] or "index.html")).read_bytes()
        else:
            self.send_error(404)
            return
        self.send_response(200)
        self.send_header("Content-Type", mime + "; charset=utf-8")
        self.send_header("Content-Length", str(len(payload)))
        self.send_header("Cache-Control", "no-store")
        self.end_headers()
        self.wfile.write(payload)


def parse_args(args=None):
    cli = argparse.ArgumentParser(description=__doc__)
    cli.add_argument("--port", type=int, default=4178)
    cli.add_argument("--nit", type=Path, default=ROOT / "target/debug/nit")
    cli.add_argument("--example", type=Path, default=ROOT / "target/debug/examples/agent_board")
    cli.add_argument("--without-proofs", action="store_true")
    cli.add_argument("--mission", type=missions.source, action="append", default=[],
                     metavar="LABEL=PATH", help="read /workspace/.nit/swarm/mis-<digits>/run.json (repeatable)")
    cli.add_argument("--include-outputs", action="store_true",
                     help="show filtered excerpts of completed tasks in trusted local missions")
    cli.add_argument("--max-run-mib", type=int, default=missions.DEFAULT_RUN_MIB, metavar="MIB",
                     help="maximum MiB per mission run.json (default %(default)s). Raise only for trusted runs")
    cli.add_argument("--terminal", action="append", default=[], metavar="LABEL=PATH",
                     help="optional status from a fresh plain-text single-pane nit screen")
    flags = cli.parse_args(args)
    if not 1 <= flags.max_run_mib <= (sys.maxsize - 1) // missions.MIB:
        cli.error("--max-run-mib must be a positive integer within the system file size range")
    labels = {label for label, _ in flags.mission}
    if len(labels) != len(flags.mission):
        cli.error("each --mission needs a unique label")
    terminals = {}
    for entry in flags.terminal:
        key, _, path = entry.partition("=")
        if not path or key not in labels:
            cli.error("--terminal needs a matching --mission label and a path")
        if key in terminals:
            cli.error("provide only one --terminal per mission label")
        terminals[key] = Path(path)
    if len(flags.mission) > missions.MAX_MISSIONS:
        cli.error(f"provide at most {missions.MAX_MISSIONS} missions")
    return flags, terminals


if __name__ == "__main__":
    flags, terminals = parse_args()
    run = simulate(flags.nit.resolve(), flags.example.resolve(), not flags.without_proofs)
    with ThreadingHTTPServer(("127.0.0.1", flags.port), Board) as server:
        server.terminals = terminals
        server.missions = flags.mission
        server.include_outputs = flags.include_outputs
        server.max_run_mib = flags.max_run_mib
        server.publisher = stream.Publisher(server)
        server.replay = json.dumps(run).encode()
        print(run["summary"], flush=True)
        print(f"Agent board at http://localhost:{server.server_port}/", flush=True)
        server.serve_forever()
