"""Collect the exact dependency notices for redistribution with both executables."""

import argparse
import json
import re
import subprocess
from collections import defaultdict
from pathlib import Path

ROOT = Path(__file__).resolve().parents[1]
OUTPUT = ROOT / "THIRD-PARTY.txt"
UPSTREAM = "Additional notices from upstream projects\n"
NOTICE = re.compile(
    r"^(licen[sc]e|copying|notices?|copyright|unlicense)([._-]|$)", re.IGNORECASE
)


def collect(previous):
    # Cargo archives sometimes omit the upstream license. Preserve the reviewed
    # text and provenance at the end of the file, keyed by exact package version.
    _, _, additional = previous.partition(UPSTREAM)
    reviewed = set(re.findall(r"^Upstream: (\S+)$", additional, re.MULTILINE))
    needed = set()
    texts = defaultdict(list)
    packages = json.loads(
        subprocess.check_output(
            ["cargo", "metadata", "--format-version", "1", "--locked"], cwd=ROOT
        )
    )["packages"]
    lines = [
        "Third-party software used by nit",
        "================================",
        "",
        "This list includes build, test and platform-specific dependencies.",
        "Notices below list the package names and files they cover. Identical texts appear once.",
        "Sources for the bundled components are under vendor/ in the nit source tree.",
        "",
    ]
    for package in sorted(packages, key=lambda p: (p["name"], p["version"])):
        directory = Path(package["manifest_path"]).parent
        name, version = package["name"], package["version"]
        key = f"{name}-{version}"
        if package["source"]:
            source = f"https://crates.io/api/v1/crates/{name}/{version}/download"
        elif directory.parent == ROOT / "vendor":
            source = directory.relative_to(ROOT).as_posix()
        else:
            continue
        files = sorted(
            f
            for f in directory.rglob("*")
            if NOTICE.match(f.name) and f.suffix != ".rs" and f.is_file()
        )
        if not any(f.parent == directory for f in files):
            needed.add(key)
        for file in files:
            text = "\n".join(
                line.rstrip() for line in file.read_text(encoding="utf-8").splitlines()
            ).strip()
            if not text:
                raise ValueError(f"Empty notice in {key}: {file}")
            texts[text].append(f"{key}/{file.relative_to(directory).as_posix()}")
        lines.append(f"{key}  ({package['license']})  {source}")
    if needed != reviewed:
        raise SystemExit(
            f"Review upstream notices in {OUTPUT.name}. "
            f"Missing {sorted(needed - reviewed)}, obsolete {sorted(reviewed - needed)}."
        )
    for i, (text, paths) in enumerate(texts.items(), 1):
        lines.extend(["", f"--- {i} ---", *paths, "", text])
    return "\n".join([*lines, "", UPSTREAM, additional.strip(), ""])


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument(
        "--check", action="store_true", help="fail if the notices are stale"
    )
    args = parser.parse_args()
    current = OUTPUT.read_text(encoding="utf-8")
    updated = collect(current)
    if args.check:
        if current != updated:
            raise SystemExit(
                "Run python3 scripts/third_party.py and review the updated notices."
            )
    else:
        OUTPUT.write_text(updated, encoding="utf-8")
