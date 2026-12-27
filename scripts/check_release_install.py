"""Smoke-test the platform installer against the real staged release archive."""

import filecmp
import os
import shutil
import subprocess
import tempfile
import threading
from functools import partial
from http.server import SimpleHTTPRequestHandler, ThreadingHTTPServer
from pathlib import Path


def check(root):
    tag, target = os.environ["TAG"], os.environ["TARGET"]
    name = f"nit-{tag}-{target}"
    archive = f"{name}.{os.environ['ARCHIVE']}"
    mirror = root / "mirror"
    folder = mirror / tag
    folder.mkdir(parents=True)
    shutil.copyfile(Path("dist") / archive, folder / archive)
    shutil.copyfile(Path("dist") / (archive + ".sha256"), folder / "SHA256SUMS")
    handler = partial(SimpleHTTPRequestHandler, directory=str(mirror))
    dest = root / "Nit test bin"
    windows = os.name == "nt"
    with ThreadingHTTPServer(("127.0.0.1", 0), handler) as server:
        threading.Thread(target=server.serve_forever, daemon=True).start()
        try:
            env = dict(os.environ, NIT_VERSION=tag, NIT_NO_MODIFY_PATH="1",
                       NIT_INSTALL_DIR=str(dest), NIT_NO_VERSION_CHECK="1",
                       NIT_DOWNLOAD_BASE=f"http://127.0.0.1:{server.server_port}")
            install = (["pwsh", "-NoProfile", "-NonInteractive", "-File", "install.ps1"]
                       if windows else ["bash", "install.sh"])
            subprocess.run(install, check=True, env=env, timeout=180)
        finally:
            server.shutdown()
    suffix = ".exe" if windows else ""
    for binary in ("nit", "nit-mcp-server"):
        executable = binary + suffix
        if not filecmp.cmp(dest / executable, Path("dist") / name / executable, shallow=False):
            raise RuntimeError(f"Installed {binary} differs from the staged binary")
    subprocess.run([dest / ("nit" + suffix), "--version"], check=True, env=env, timeout=30)
    # Starting on a closed input stream exercises the second binary's runtime
    # dependencies without connecting to an editor or opening a real socket.
    env.update(NIT_MCP_BACKCHANNEL_PORT="1", NIT_MCP_BACKCHANNEL_SOCKET=str(root / "unused"))
    subprocess.run([dest / ("nit-mcp-server" + suffix)], stdin=subprocess.DEVNULL,
                   check=True, env=env, timeout=30)


if __name__ == "__main__":
    with tempfile.TemporaryDirectory() as directory:
        check(Path(directory))
