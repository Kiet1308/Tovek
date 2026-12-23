#!/usr/bin/env python3
"""Run every pinned library source and its output in the mock Roblox (scripts/mock_world) and compare all events.

    mock_sources.py --mock mock-world REPORT...

REPORT: what public_source_roundtrip.py wrote. The output is compiled at the
level of its input. This is the evidence a lower entry in a proof lock needs.
"""
import argparse
import collections
import concurrent.futures
import json
import pathlib
import subprocess

DRIVER = pathlib.Path(__file__).resolve().parent / "mock_world/driver.luau"


def replay(mock, row, seeds):
    """The lines of the mock world, one for each seed."""
    try:
        run = subprocess.run([str(mock), "--level", str(row["opt"]), row["input"], row["output"], str(DRIVER), *seeds],
                             capture_output=True, timeout=120)
    except subprocess.TimeoutExpired:
        return ["HANG"]
    lines = run.stdout.decode("utf-8", errors="replace").splitlines()
    return [*lines, f"CRASH {run.returncode}"] if run.returncode else lines


def main():
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument("--mock", type=pathlib.Path, required=True)
    parser.add_argument("--seeds", type=int, default=4)
    parser.add_argument("--workers", type=int, default=4)
    parser.add_argument("reports", type=pathlib.Path, nargs="+")
    args = parser.parse_args()
    mock, seeds = args.mock.resolve(strict=True), [str(seed) for seed in range(args.seeds)]
    rows = [row for path in args.reports for row in json.loads(path.read_text(encoding="utf-8"))["rows"]]
    count, differ = collections.Counter(), 0
    with concurrent.futures.ThreadPoolExecutor(args.workers) as pool:
        for row, lines in zip(rows, pool.map(lambda row: replay(mock, row, seeds), rows)):
            words = [line.split(" ")[0] for line in lines]
            seen = [word for word in words if word in ("OK", "CUT", "DIFF", "COMPILE", "HANG", "CRASH")]
            count.update(seen)
            if len(seen) != len(seeds) or set(seen) - {"OK", "CUT"}:
                differ += 1
                print(f"{row['repo']}/{row['file']} O{row['opt']}", *lines[:40], sep="\n  ")
    print(f"{len(rows)} outputs, {dict(count)}, {differ} differ")
    return int(bool(differ) or not rows)


if __name__ == "__main__":
    raise SystemExit(main())
