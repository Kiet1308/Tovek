#!/usr/bin/env python3
"""Opt-in, local Luau release comparison. No VM, cache, network, or source in reports.

Use the old binary for a real rollback. Without --stable, the control is the
candidate's general CFG path and the report says so. An optional policy selects
which successful output is kept when --emit is requested. Extra comparisons
never affect the chosen result. Read raw bytecode only, in deterministic order.
"""
from __future__ import annotations

import argparse
import base64
import hashlib
import json
import math
import os
from pathlib import Path
import subprocess
import tempfile
import time

from check_engine import ROBLOX
from roadmap_v2 import ROOT, sha256

FIXTURES = ROOT / "luau-lifter/tests/fixtures"
SCHEMA = "tovek-release/1"


def digest(data):
    return hashlib.sha256(data).hexdigest()


def unique(fields):
    obj = dict(fields)
    if len(obj) != len(fields):
        raise ValueError("duplicate field")
    return obj


def integer(n, lo, hi):
    return type(n) is int and lo <= n <= hi


def load_policy(path, builds):
    """Only explicit version, group and encoding triples can opt in."""
    data = json.loads(path.read_bytes(), object_pairs_hook=unique)
    if (not isinstance(data, dict) or set(data) != {"schema", "builds", "routes"}
            or data["schema"] != SCHEMA or data["builds"] != builds
            or not isinstance(data["routes"], list) or len(data["routes"]) > 1024):
        raise ValueError("unknown release schema or unpinned build pair")
    result = {}
    for r in data["routes"]:
        if (not isinstance(r, dict) or set(r) != {"version", "group", "key", "percent"}
                or not integer(r["version"], 1, 255) or not integer(r["percent"], 0, 100)
                or type(r["key"]) is not int or r["key"] not in (1, 203)
                or not isinstance(r["group"], str) or not 0 < len(r["group"]) <= 120):
            raise ValueError("bad release rule")
        key = (r["version"], r["group"], r["key"])
        if key in result:
            raise ValueError("duplicate version/group/key")
        result[key] = r["percent"]
    return result


def select(routes, version, group, key, fingerprint):
    # Consistent across machines, independent of discovery order or the build.
    percent = routes.get((version, group, key), 0)
    return "candidate" if int(fingerprint[:16], 16) % 100 < percent else "stable"


def discover(path):
    if path.is_file():
        yield path
        return
    if not path.is_dir():
        raise ValueError("expected a raw bytecode file or directory")
    # Order each directory independently. A sample need never list the
    # rest of a large dump. Never leave the input root via a junction.
    def fail(error):
        raise error
    for folder, dirs, names in os.walk(path, onerror=fail):
        root = Path(folder)
        dirs[:] = sorted(d for d in dirs if (root / d).resolve() == root / d)
        for name in sorted(names):
            f = root / name
            if f.suffix == ".luaubc" and f.is_file() and not f.is_symlink():
                yield f


def run(executable, raw, name, key, *, general, timeout, output_bytes, directory):
    """Each build sees the same sealed copy, flags, name and encoding."""
    # Use the folder transport even for one job. It takes an explicit key
    # and never retries a refused plain input as Roblox client bytecode.
    inputs = directory / "in"
    inputs.mkdir()
    (inputs / (name + ".lua")).write_bytes(base64.b64encode(raw))
    out = directory / "out" / (name + ".luau")
    command = [executable, "decompile-folder", inputs, directory / "out",
               "--strict-no-synthetic-control", "--threads", "1", "--key", str(key)]
    if general:
        command.extend(("--engine", "general"))
    start = time.monotonic()
    try:
        proc = subprocess.run(command, stdin=subprocess.DEVNULL, stdout=subprocess.DEVNULL,
                              stderr=subprocess.DEVNULL, timeout=timeout)
    except subprocess.TimeoutExpired:
        return dict(status="timeout", seconds=time.monotonic() - start), None
    record = dict(exit=proc.returncode, seconds=time.monotonic() - start)
    if proc.returncode != 0:
        return record | dict(status="failed"), None
    if not out.is_file() or not out.stat().st_size:
        return record | dict(status="no_output"), None
    if out.stat().st_size > output_bytes:
        return record | dict(status="output_limit"), None
    source = out.read_bytes()
    if not source.strip():
        return record | dict(status="no_output"), None
    return record | dict(status="emitted", sha256=digest(source), bytes=len(source)), source


def compare(args):
    if not all(integer(n, 1, 1 << 40) for n in (args.files, args.input_bytes, args.output_bytes)):
        raise ValueError("file and byte budgets must be positive")
    if not all(math.isfinite(t) and t > 0 for t in (args.seconds, args.timeout)):
        raise ValueError("time budgets must be positive and finite")
    fixtures = args.input is None
    source = FIXTURES if fixtures else args.input.resolve(strict=True)
    if not args.group or len(args.group) > 120 or not fixtures and args.group == "fixtures":
        raise ValueError("custom inputs require an explicit --group other than fixtures")
    if not args.rollback and not args.lifter:
        raise ValueError("--lifter is required except with --rollback")
    if (args.policy or args.emit or args.rollback or args.selected_only) and not args.stable:
        raise ValueError("release routing requires --stable")
    if fixtures and args.key != 1:
        raise ValueError("the fixture archive supplies its own per-file key")
    if args.emit and args.emit.exists():
        raise ValueError("choose a fresh --emit directory")
    if args.emit and (args.emit.resolve().is_relative_to(source) or args.report.resolve().is_relative_to(args.emit.resolve())):
        raise ValueError("keep the report, inputs and emitted files separate")
    executables = dict(stable=(args.stable or args.lifter).resolve(strict=True))
    if not args.rollback:
        executables["candidate"] = args.lifter.resolve(strict=True)
    builds = {k: sha256(p) for k, p in executables.items()}
    # Emergency rollback must not depend on an old policy matching a new build.
    policy_hash = sha256(args.policy) if args.policy and not args.rollback else None
    routes = load_policy(args.policy, builds) if policy_hash else {}
    compare_both = not (args.rollback or args.selected_only)
    begin = time.monotonic()
    deadline = begin + args.seconds
    rows = []
    report = dict(schema="tovek-comparison/1", builds=builds, group=args.group,
                  control="binary" if args.stable else "general", rollback=args.rollback,
                  policy_sha256=policy_hash, shadow=compare_both,
                  limits=dict(files=args.files, input_bytes=args.input_bytes, seconds=args.seconds,
                              output_bytes=args.output_bytes, timeout=args.timeout), rows=rows)
    used = output = compared = attempted = 0
    if args.emit:
        args.emit.mkdir(parents=True)
    with tempfile.TemporaryDirectory() as tmp:
        work = Path(tmp)
        for path in discover(source):
            if len(rows) == args.files or time.monotonic() >= deadline:
                report["stopped"] = "files" if len(rows) == args.files else "time"
                break
            key = 203 if fixtures and path.stem in ROBLOX else args.key
            row = {"index": len(rows), "key": key}
            rows.append(row)
            # Avoid disclosing script paths in the report. Relative names are
            # only used to mirror the requested local output tree.
            rem = args.input_bytes - used
            if not rem or path.stat().st_size > rem:
                row["status"] = "input_limit"
                continue
            with path.open("rb") as f:
                raw = f.read(rem + 1)
            if len(raw) > rem:
                row["status"] = "input_limit"
                continue
            used += len(raw)
            if not raw or raw[0] == 0:
                row["status"] = "invalid_input"
                continue
            fingerprint = digest(raw)
            chosen = select(routes, raw[0], args.group, key, fingerprint)
            row.update(input=fingerprint, version=raw[0], selected=chosen, bytes=len(raw))
            selected = None
            attempted += 1
            pair = [chosen]
            if compare_both:
                pair.append("candidate" if chosen == "stable" else "stable")
            for tag in pair:
                left = deadline - time.monotonic()
                if left <= 0:
                    row[tag] = dict(status="time_limit")
                    continue
                with tempfile.TemporaryDirectory(dir=work) as temp:
                    entry, data = run(executables[tag], raw, path.stem, key,
                                      general=tag == "stable" and not args.stable,
                                      timeout=min(left, args.timeout), output_bytes=args.output_bytes,
                                      directory=Path(temp))
                row[tag] = entry
                if chosen == tag:
                    selected = data
            row["status"] = row[chosen]["status"]
            if compare_both:
                if all(row[tag]["status"] == "emitted" for tag in pair):
                    row["comparison"] = "same" if row["candidate"]["sha256"] == row["stable"]["sha256"] else "different"
                    compared += 1
                else:
                    row["comparison"] = "unavailable"
            if args.emit and selected is not None:
                target = args.emit / (path.relative_to(source) if source.is_dir() else Path(path.name)).with_suffix(".luau")
                target.parent.mkdir(parents=True, exist_ok=True)
                with target.open("xb") as f:
                    f.write(selected)
                output += 1
    if any(sha256(p) != builds[k] for k, p in executables.items()):
        raise ValueError("an executable changed during comparison")
    if policy_hash and sha256(args.policy) != policy_hash:
        raise ValueError("the release policy changed during comparison")
    report.update(input_bytes=used, seconds=time.monotonic() - begin, attempted=attempted, compared=compared, saved=output)
    return report


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--lifter", type=Path)
    parser.add_argument("--stable", type=Path)
    parser.add_argument("--input", type=Path, help="raw input or folder of *.luaubc (default: repository fixtures)")
    parser.add_argument("--key", type=int, default=1, choices=(1, 203))
    parser.add_argument("--group", default="fixtures")
    parser.add_argument("--report", type=Path, required=True)
    parser.add_argument("--policy", type=Path, help="local build pins and candidate percentages")
    parser.add_argument("--emit", type=Path, help="optional new directory, selected outputs only")
    parser.add_argument("--rollback", action="store_true", help="run only the stable executable")
    parser.add_argument("--selected-only", action="store_true", help="skip shadow work, run the selected binary once")
    parser.add_argument("--files", type=int, default=24)
    parser.add_argument("--input-bytes", type=int, default=4 << 20)
    parser.add_argument("--output-bytes", type=int, default=16 << 20)
    parser.add_argument("--seconds", type=float, default=90)
    parser.add_argument("--timeout", type=float, default=10)
    args = parser.parse_args()
    try:
        if args.report.exists():
            raise ValueError("choose a fresh --report path")
        report = compare(args)
        args.report.parent.mkdir(parents=True, exist_ok=True)
        with args.report.open("x", encoding="utf-8") as file:
            json.dump(report, file, indent=2)
    except (OSError, ValueError) as exc:
        parser.error(str(exc))
    print(f"{report['attempted']} attempted, {report['compared']} compared, {report['saved']} saved")
    return int(not report["attempted"] or any(
        row["status"] != "emitted" or row.get("comparison") == "unavailable" for row in report["rows"]
    ) or report.get("stopped") == "time" or bool(args.emit and report.get("stopped")))


if __name__ == "__main__":
    raise SystemExit(main())
