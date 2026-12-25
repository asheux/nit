#!/usr/bin/env python3
"""Calibrate Nit's saved-source CLI on independent integer guards.

Build with cargo build --locked -p nit first. Optional --quixbugs DIR reads a
local checkout. No project or benchmark code is imported, compiled, or run.
A discrepancy in the generated fixtures exits 1. Timings and the optional
QuixBugs counts are descriptive only.
"""
import argparse
import itertools
import json
import os
import re
import subprocess
import tempfile
import time
from collections import Counter
from pathlib import Path

NIT = Path(__file__).resolve().parents[1] / "target/debug" / ("nit.exe" if os.name == "nt" else "nit")

# Grammar label, suffix, and a single if per file. These are parser inputs,
# not compilation units: e.g., a call in an unsupported guard is unresolved.
LANGUAGES = [
    ("rust", "rs", "fn f(x: i32, y: i32) { if %s {} }"),
    ("python", "py", "def f(x, y):\n    if %s:\n        pass"),
    ("go", "go", "package p\nfunc f(x, y int) { if %s {} }"),
    ("c", "c", "void f(int x, int y) { if (%s) {} }"),
    ("cpp", "cpp", "void f(int x, int y) { if (%s) {} }"),
    ("java", "java", "class C { void f(int x, int y) { if (%s) {} } }"),
    ("csharp", "cs", "class C { void F(int x, int y) { if (%s) {} } }"),
    ("javascript", "js", "function f(x, y) { if (%s) {} }"),
    ("typescript", "ts", "function f(x: number, y: number) { if (%s) {} }"),
    ("tsx", "tsx", "function F(x: number, y: number) { if (%s) return <b/>; return null; }"),
    ("php", "php", "<?php function f($x, $y) { if (%s) {} }"),
    ("ruby", "rb", "def f(x, y)\n  if %s\n    return true\n  end\nend"),
    ("kotlin", "kt", "fun f(x: Int, y: Int) { if (%s) {} }"),
    ("swift", "swift", "func f(_ x: Int, _ y: Int) { if %s {} }"),
    ("lua", "lua", "function f(x, y) if %s then return true end end"),
    ("zig", "zig", "fn f(x: i32, y: i32) void { if (%s) {} }"),
]

# The oracle uses Python predicates, not Nit's partition or source evaluation.
# All literals are in [-12, 12]. Enumerating every integer there and two on
# either side realizes each ordering (including ties) of x,y and the literals.
VALUES = range(-14, 15)
BASELINE = [
    ("x > 0 && x < 1", lambda x, y: 0 < x < 1),
    ("x <= 0 || x > 0", lambda x, y: x <= 0 or x > 0),
    ("x > 0 && x < 2", lambda x, y: 0 < x < 2),
]
# Reserved combinations chosen separately from unit tests, fixed for repeat runs.
RESERVED = [
    ("-9 <= x && x < -8", lambda x, y: x == -9),
    ("4 <= x && x < y && y <= 5", lambda x, y: (x, y) == (4, 5)),
    ("x > y && y > 10 && x <= 11", lambda x, y: 10 < y < x <= 11),
    ("x < -7 || x >= 9 && x != 11", lambda x, y: x < -7 or (x >= 9 and x != 11)),
    ("x != 11 && y > 5 || x == 11 && y <= 5", lambda x, y: (x == 11) == (y <= 5)),
    ("x > y || y > 6 || x <= 6", lambda x, y: not (6 < x <= y <= 6)),
    ("(x < -8 || x > 4) && x >= -8 && x <= 4", lambda x, y: not -8 <= x <= 4 and -8 <= x <= 4),
    ("(x < -8 || x > 4) && x >= -8 || x <= 4", lambda x, y: x > 4 or x <= 4),
    ("x < y && y < x || x == -12", lambda x, y: x == -12),
]
# Valid syntax, but a partial model of just one sub-expression would mislead.
UNSUPPORTED = [
    ("x > 7 && x < 5 || probe()", None),
    ("x >= 7 && y + 3 > 12", None),
    ("x == 7 || y * y > 11", None),
]
GROUPS = {"baseline": BASELINE, "reserved": RESERVED, "unsupported": UNSUPPORTED}


def render(expr, ext):
    if ext in ("py", "lua", "zig"):
        expr = expr.replace("&&", "and").replace("||", "or")
    if ext == "lua":
        expr = expr.replace("!=", "~=")
    if ext == "php":
        expr = re.sub(r"\b([xy])\b", r"$\1", expr)
    return expr


def scan(files):
    with tempfile.TemporaryDirectory() as root:
        for name, data in files.items():
            (Path(root) / name).write_bytes(data)
        start = time.perf_counter()
        result = subprocess.run(
            [NIT, "verify", "--workspace", "--json"], cwd=root, capture_output=True
        )
        elapsed = time.perf_counter() - start
    try:
        report = json.loads(result.stdout)
    except ValueError as err:
        raise RuntimeError(f"Expected JSON from nit: {result.stderr!r}") from err
    codes = {"checked": 0, "findings": 1, "incomplete": 2}
    if result.returncode != codes.get(report.get("status")):
        raise RuntimeError(f"Unexpected CLI result: {result.returncode}, {report}, {result.stderr}")
    coverage = report["coverage"]
    cert = report["branch_certificate"]
    checks = cert["payload"]["report"]["checks"] if cert else []
    fields = ("visited", "parsed", "errors", "skipped", "guards", "constant", "guard_files", "truncated")
    print(f"{report['status']} in {elapsed:.3f}s:", " ".join(f"{k}={coverage[k]}" for k in fields))
    if coverage["guards"] != len(checks):
        raise ValueError("Coverage count does not match the certificate")
    return coverage, checks


def validate(check, expr, predicate):
    expected = {predicate(x, y) for x, y in itertools.product(VALUES, repeat=2)}
    actual = set()
    for witness in check["witness"]:
        assignments, _, outcome = witness.partition(" → ")
        values = {key: int(n) for key, n in re.findall(r"\$?([xy]) = (-?\d+)", assignments)}
        if set(values) != set(re.findall(r"\b[xy]\b", expr)):
            return "bad assignment"
        truth = predicate(values.get("x"), values.get("y"))
        if outcome != str(truth).lower():
            return "wrong witness"
        actual.add(truth)
    if len(check["witness"]) != len(expected) or actual != expected:
        return "wrong classification"
    if check["status"] != ("SUCCESS" if len(expected) == 2 else "FAILURE"):
        return "wrong classification"
    return "both" if len(actual) == 2 else ("true only" if True in actual else "false only")


def calibrate():
    files, cases = {}, {}
    for language, ext, template in LANGUAGES:
        for group, examples in GROUPS.items():
            for index, (expr, predicate) in enumerate(examples):
                name = f"{group}_{index}.{ext}"
                files[name] = (template % render(expr, ext) + "\n").encode()
                cases[name] = group, language, expr, predicate
    if len(files) >= 512:
        raise ValueError("Split the fixture set before reaching Nit's condition cap")
    print(f"Independent integer guards: {len(files)} files, {len(LANGUAGES)} grammar labels")
    print("Oracle: x,y in [-14, 14]. Both outcomes, true only, false only, or unsupported.")
    coverage, checks = scan(files)
    found = {check["location"].rsplit(":", 2)[0]: check for check in checks}
    if len(found) != len(checks) or found.keys() - files.keys():
        raise ValueError("Duplicate or unknown file in the branch certificate")
    errors = Counter()
    for language, _, _ in LANGUAGES:
        parsed = coverage["languages"].get(language, {}).get("parsed", 0)
        if parsed != len(files) // len(LANGUAGES):
            errors["parse gap"] += 1
            print(f"  {language}: {parsed} parsed")
    stats = {group: Counter() for group in GROUPS}
    for name, (group, language, expr, predicate) in cases.items():
        if predicate is None:
            result = "unexpected" if name in found else "abstained"
        else:
            result = validate(found[name], expr, predicate) if name in found else "missed"
        stats[group][result] += 1
        if result not in ("abstained", "both", "true only", "false only"):
            errors[result] += 1
            print(f"  {language} {result}: {expr}")
    for group, counts in stats.items():
        print(f"{group}: " + ", ".join(f"{k}={v}" for k, v in sorted(counts.items())))
    print(f"Missed={errors['missed']} unexpected={errors['unexpected']} "
          f"total discrepancies={sum(errors.values())}")
    return bool(errors) or coverage["truncated"]


def quixbugs(root):
    # Match the same algorithms across all four trees, excluding helpers,
    # tests, compiled classes, and extra subdirectories.
    groups = {}
    for suffix, ext in (("java_programs", "java"), ("python_programs", "py")):
        for prefix in ("", "correct_"):
            folder = root / (prefix + suffix)
            groups[folder.name] = {
                p.stem.lower(): p for p in folder.glob(f"*.{ext}")
                if p.is_file() and not p.is_symlink() and not p.stem.endswith("_test")
                and p.stem.lower() not in ("node", "weightededge")
            }
    names = sorted(set.intersection(*(set(files) for files in groups.values())))
    if len(names) != 40:
        raise ValueError(f"Expected 40 common QuixBugs algorithms, found {len(names)} in {root}")
    print("\nQuixBugs: 40 paired algorithms per language. Coverage only, no tests or bug attribution.")
    for label, paths in groups.items():
        print(label, end=": ")
        _, checks = scan({paths[k].name: paths[k].read_bytes() for k in names})
        modeled = sorted({c["location"].rsplit(":", 2)[0] for c in checks})
        findings = sorted(c["location"] for c in checks if c["status"] == "FAILURE")
        print("  modeled files:", ", ".join(modeled) or "none")
        print("  constant conditions:", ", ".join(findings) or "none")


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--quixbugs", type=Path, help="read source files from a local QuixBugs checkout")
    args = parser.parse_args()
    if not NIT.is_file():
        parser.error(f"Missing {NIT}. Build with cargo build --locked -p nit")
    failed = calibrate()
    if args.quixbugs:
        quixbugs(args.quixbugs)
    raise SystemExit(int(failed))
