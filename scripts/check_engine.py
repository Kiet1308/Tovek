#!/usr/bin/env python3
"""Offline V3 shadow runs. Compare observers within each build, never bless a new baseline.

A matching text hash proves observer transparency only. It is independent of
VM, source fidelity and compiler checks. Pinned reference commits are recorded
for provenance. Supply executables built at those revisions to include them.
"""
from __future__ import annotations

import argparse
import base64
from collections import Counter
import json
from pathlib import Path
import subprocess
import tempfile

from provenance_fixtures import select_audit_rows
from roadmap_v2 import ROOT, run, sha256

REVISIONS = {
    "v27": "4a8f4576e0f089bcec18f0856846e3ab0c19709a",
    "v3": "7378e6ac58e3d9a380b906f1ce787f14a7eddbe4",
    "pr14": "e08cacf92b871c7109321cf9ed6c5cffd2a8a420",
    "pr15": "e45968d1a0fe26928144eaa890be89c975b48fb2",
}
MODES = {"plain": 1, "stats": 1, "trace": 4, "both": 4}
ROBLOX = {"events_shared_return", "vector_spelling_roblox", "folded_angles", "register_of_a_dead_local_roblox",
          "more_variables_than_room"}


def cases(public):
    for path in sorted((ROOT / "luau-lifter/tests/fixtures").glob("*.luaubc")):
        yield 203 if path.stem in ROBLOX else 1, Path("fixtures", path.stem + ".lua"), path
    if public:
        report = json.loads(public.read_bytes())
        passed, coverage = select_audit_rows(report, public=True)
        for row in passed + coverage["refusals"]:
            name = Path(row["repo"], f"O{row['opt']}", row["file"]).with_suffix(".lua")
            yield 1, name, Path(row["input"])


def classify(output, diagnostics, timeout):
    if timeout:
        return {"status": "timeout"}
    if diagnostics:
        return {"status": "fail" if output.exists() else diagnostics[0], "diagnostic": diagnostics[1]}
    if not output.is_file():
        return {"status": "unknown"}
    if not output.stat().st_size:
        return {"status": "fail", "diagnostic": "empty output"}
    return {"status": "pass", "sha256": sha256(output)}


def failures(stderr):
    result = {}
    lines = stderr.decode("utf-8", errors="replace").splitlines()
    for i, line in enumerate(lines):
        if line.startswith("FAIL "):
            reason = lines[i + 1].strip() if i + 1 < len(lines) else ""
            code = "fail"
            if "invalid bytecode" in reason.lower():
                code = "invalid"
            elif "refus" in reason.lower() or "synthetic" in reason.lower():
                code = "refused"
            result[line[5:].replace("\\", "/")] = code, reason[:600]
    return result


def compare(exe, root, inputs, key, rows, mode, timeout, extra):
    threads = MODES[mode]
    output = root / f"{key}-{mode}"
    stats = output.with_suffix(".json")
    cmd = [exe, "decompile-folder", inputs, output, "--key", key, "--threads", threads,
           "--strict-no-synthetic-control", *extra]
    if mode in ("trace", "both"):
        cmd.append("--emit-binding-provenance")
    if mode in ("stats", "both"):
        cmd.extend(["--stats-json", stats])
    try:
        proc, elapsed = run(cmd, timeout=timeout, threads=threads)
        result = {"exit": proc.returncode, "seconds": elapsed}
        diagnostics = failures(proc.stderr)
        if proc.returncode:
            result["stderr"] = proc.stderr[-1000:].decode("utf-8", errors="replace")
    except subprocess.TimeoutExpired:
        result, diagnostics = {"exit": None}, {}
    if mode in ("stats", "both") and result["exit"] == 0:
        if not stats.is_file() or len(json.loads(stats.read_bytes())["scripts"]) != len(rows):
            result["invalid_stats"] = True
    for name, record in rows.items():
        record[mode] = classify((output / name).with_suffix(".luau"),
                                diagnostics.get(name), result["exit"] is None)
    return result


def summarize(rows):
    counts = Counter()
    for record in rows.values():
        outcomes = [record[mode]["status"] for mode in MODES]
        record["status"] = next((s for s in outcomes if s != "pass"), "pass")
        if record["status"] == "pass":
            changed = [m for m in MODES if record[m]["sha256"] != record["plain"]["sha256"]]
            if changed:
                record.update(status="fail", drift=changed)
        counts[record["status"]] += 1
    return dict(counts)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    for arg in ("lifter", "report"):
        parser.add_argument("--" + arg, required=True, type=Path)
    for arg in ("public-report", "v3", "pr15", "temp-dir"):
        parser.add_argument("--" + arg, type=Path)
    parser.add_argument("--timeout", type=int, default=240)
    parser.add_argument("--lifter-arg", action="append", default=[])
    args = parser.parse_args()
    report = dict(schema="tovek-shadow/1", reference_commits=REVISIONS, inputs={}, runs={},
                  lifter_args=args.lifter_arg)
    with tempfile.TemporaryDirectory(dir=args.temp_dir) as tmp:
        work = Path(tmp)
        for key, name, path in cases(args.public_report):
            target = work / str(key) / name
            if (not target.resolve().is_relative_to(work / str(key))
                    or name.as_posix() in report["inputs"]):
                parser.error(f"duplicate or escaping fixture name {name}")
            target.parent.mkdir(parents=True, exist_ok=True)
            target.write_bytes(base64.b64encode(path.read_bytes()))
            report["inputs"][name.as_posix()] = dict(key=key, sha256=sha256(path))
        if not report["inputs"]:
            parser.error("no bytecode fixtures")
        for tag, executable in [("v3", args.v3), ("pr15", args.pr15), ("candidate", args.lifter)]:
            if not executable:
                continue
            exe = executable.resolve(strict=True)
            root = work / tag
            root.mkdir()
            entry = dict(sha256=sha256(exe), batches={}, cases={})
            report["runs"][tag] = entry
            for key in sorted({row["key"] for row in report["inputs"].values()}):
                rows = {n: {} for n, row in report["inputs"].items() if row["key"] == key}
                for mode in MODES:
                    batch = compare(exe, root, work / str(key), key, rows, mode, args.timeout,
                                    args.lifter_arg if tag == "candidate" else [])
                    entry["batches"][f"{key}-{mode}"] = batch
                entry["cases"].update(rows)
            if sha256(exe) != entry["sha256"]:
                parser.error(f"{tag} binary changed during replay")
            entry["summary"] = summarize(entry["cases"])
            print(tag, entry["summary"], flush=True)
        candidate = report["runs"]["candidate"]
        for tag, reference in report["runs"].items():
            if tag != "candidate":
                candidate.setdefault("changed", {})[tag] = [
                    name for name, row in reference["cases"].items()
                    if row["plain"] != candidate["cases"][name]["plain"]]
    args.report.parent.mkdir(parents=True, exist_ok=True)
    args.report.write_text(json.dumps(report, indent=2) + "\n", encoding="utf-8")
    return int(candidate["summary"] != {"pass": len(report["inputs"])}
               or any(b["exit"] != 0 or b.get("invalid_stats") for b in candidate["batches"].values()))


if __name__ == "__main__":
    raise SystemExit(main())
