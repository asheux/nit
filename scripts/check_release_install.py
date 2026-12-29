"""Smoke-test the platform installer against the real staged release archive."""

import filecmp
import os
import shutil
import subprocess
import tarfile
import tempfile
import threading
import zipfile
from functools import partial
from http.server import SimpleHTTPRequestHandler, ThreadingHTTPServer
from pathlib import Path

NOTICES = (Path("LICENSE"), Path("NOTICE"), Path("THIRD-PARTY.txt"))


def check_notices(archive, name):
    """Check the download itself, including notices outside the executable directory."""
    opener = zipfile.ZipFile if archive.suffix == ".zip" else tarfile.open
    with opener(archive) as bundle:
        def read(path):
            member = f"{name}/{path}"
            if isinstance(bundle, zipfile.ZipFile):
                return bundle.read(member)
            with bundle.extractfile(member) as stream:
                return stream.read()

        for file in (*NOTICES, *Path("vendor").rglob("LICENSE*")):
            if read(file.as_posix()) != file.read_bytes():
                raise RuntimeError(f"Packaged {file} differs from the checkout")
        revision = subprocess.check_output(["git", "rev-parse", "HEAD"], text=True).strip()
        source = f"https://github.com/asheux/nit/archive/{revision}.tar.gz"
        if source.encode() not in read("SOURCE.txt").splitlines():
            raise RuntimeError("The source link must match the release checkout")
        return source


def check(root):
    tag, target = os.environ["TAG"], os.environ["TARGET"]
    name = f"nit-{tag}-{target}"
    archive = f"{name}.{os.environ['ARCHIVE']}"
    source = check_notices(Path("dist") / archive, name)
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
        terms = subprocess.check_output([dest / executable, "--license"], env=env, timeout=30)
        if source.encode() not in terms.splitlines():
            raise RuntimeError(f"Installed {binary} has no matching source link")
        for file in NOTICES:
            if file.read_bytes() not in terms:
                raise RuntimeError(f"Installed {binary} --license is missing {file}")
    subprocess.run([dest / ("nit" + suffix), "--version"], check=True, env=env, timeout=30)
    # Starting on a closed input stream exercises the second binary's runtime
    # dependencies without connecting to an editor or opening a real socket.
    env.update(NIT_MCP_BACKCHANNEL_PORT="1", NIT_MCP_BACKCHANNEL_SOCKET=str(root / "unused"))
    subprocess.run([dest / ("nit-mcp-server" + suffix)], stdin=subprocess.DEVNULL,
                   check=True, env=env, timeout=30)


if __name__ == "__main__":
    with tempfile.TemporaryDirectory() as directory:
        check(Path(directory))
