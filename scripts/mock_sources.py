#!/usr/bin/env python3
"""Run scripts and their output in the mock Roblox (scripts/mock_world) and compare all events.

    mock_sources.py --mock mock-world REPORT...
    mock_sources.py --mock mock-world --lifter luau-lifter --key 203 --work OUT --bytecode DIR

REPORT: what public_source_roundtrip.py wrote; the output is compiled at the
level of its input. This is the evidence a lower entry in a proof lock needs.
DIR: any bytecode, `.luac` or `.luaubc`; its output goes to OUT and is compiled
at `--level`.
"""
import argparse
import collections
import concurrent.futures
import json
import pathlib
import subprocess

DRIVER = pathlib.Path(__file__).resolve().parent / "mock_world/driver.luau"


def replay(args, row, seeds):
    """The lines of the mock world, one for each seed."""
    try:
        if "output" not in row:
            row["output"] = str(args.work / f"{row['number']}.luau")
            lifter = [str(args.lifter), row["input"], "-o", row["output"], *(["-e"] if args.key == 203 else [])]
            made = subprocess.run(lifter, capture_output=True, timeout=120)
            if made.returncode:
                return [f"REFUSED {made.stderr.decode('utf-8', errors='replace').strip()[:300]}"]
        world = [str(args.mock), "--key", str(args.key), "--level", str(row["opt"]), row["input"], row["output"], str(DRIVER)]
        run = subprocess.run([*world, *seeds], capture_output=True, timeout=120)
    except subprocess.TimeoutExpired:
        return ["HANG"]
    lines = run.stdout.decode("utf-8", errors="replace").splitlines()
    return [*lines, f"CRASH {run.returncode}"] if run.returncode else lines


def main():
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument("--mock", type=pathlib.Path, required=True)
    parser.add_argument("--seeds", type=int, default=4)
    parser.add_argument("--workers", type=int, default=4)
    parser.add_argument("--bytecode", type=pathlib.Path)
    parser.add_argument("--lifter", type=pathlib.Path, help="for --bytecode")
    parser.add_argument("--work", type=pathlib.Path, help="for the outputs of --bytecode")
    parser.add_argument("--key", type=int, choices=(1, 203), default=1, help="203: bytecode of a Roblox client")
    parser.add_argument("--level", type=int, default=1, help="-O of the scripts below --bytecode")
    parser.add_argument("reports", type=pathlib.Path, nargs="*")
    args = parser.parse_args()
    args.mock, seeds = args.mock.resolve(strict=True), [str(seed) for seed in range(args.seeds)]
    rows = [row for path in args.reports for row in json.loads(path.read_text(encoding="utf-8"))["rows"]]
    if args.bytecode:
        if not (args.lifter and args.work):
            parser.error("--bytecode needs --lifter and --work")
        args.lifter = args.lifter.resolve(strict=True)
        args.work.mkdir(parents=True, exist_ok=True)
        files = sorted(path for path in args.bytecode.rglob("*") if path.suffix in (".luac", ".luaubc"))
        rows += [{"repo": args.bytecode, "file": path.relative_to(args.bytecode), "input": str(path), "opt": args.level, "number": at}
                 for at, path in enumerate(files)]
    count, differ = collections.Counter(), 0
    with concurrent.futures.ThreadPoolExecutor(args.workers) as pool:
        for row, lines in zip(rows, pool.map(lambda row: replay(args, row, seeds), rows)):
            words = [line.split(" ")[0] for line in lines]
            seen = [word for word in words if word in ("OK", "CUT", "DIFF", "COMPILE", "HANG", "CRASH", "REFUSED")]
            count.update(seen)
            if len(seen) != len(seeds) or set(seen) - {"OK", "CUT"}:
                differ += 1
                print(f"{row['repo']}/{row['file']} O{row['opt']}", *lines[:40], sep="\n  ")
    print(f"{len(rows)} outputs, {dict(count)}, {differ} differ")
    return int(bool(differ) or not rows)


if __name__ == "__main__":
    raise SystemExit(main())
