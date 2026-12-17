#!/usr/bin/env python3
"""Replay real record copies with an independent compiler and sandboxed VM.

Inline events are compared on the unmodified source and decompiler result.
Only execution wraps both sources in the same offline bench_support stub.
This covers the named helpers, not every operation in the programs.
"""

import argparse
import collections
import json
from pathlib import Path
import subprocess
import tempfile

from bytecode_roundtrip import parse_chunk
from check_inline_corpus import compile_source, run
from inline_oracle import PIN, compile_labeled, digest


# Hash the upstream benchmark files after CRLF normalization. The source,
# compiler and runtime are from the same pinned Luau checkout as the labeler.
CASES = {
    "vibemark67/physics": (
        "6d0a1b9d54a472d2559706a39d432c994defb34dea84af98739eff2fa1306022",
        {"vec": 428, "createDistanceJoint": 22, "createRevoluteJoint": 31, "createWheelJoint": 4},
    ),
    "zefbench/cdx": (
        "36a5b9f921c097ad0e42aa1baf6cb9fded6339cb0c9b5bfa38e07aa60c19f434",
        {"RBNode_new": 1},
    ),
}


def selected_events(data, events, expected):
    chunk = parse_chunk(data, 1)
    names = {}
    for index, proto in enumerate(chunk.protos):
        if proto.name:
            name = chunk.strings[proto.name - 1].decode("utf-8")
            if name in expected:
                if name in names.values():
                    raise ValueError(f"ambiguous helper {name}")
                names[index] = name
    selected = []
    for event in events:
        owner, lexical, helper = (event[k] for k in ("owner", "lexical", "helper"))
        if helper not in names:
            continue
        def shape(i):
            f = chunk.protos[i]
            return i, f.num_params, f.is_vararg
        selected.append((names[helper], shape(owner), shape(lexical), shape(helper),
                         event["depth"], event["result_count"]))
    totals = collections.Counter(row[0] for row in selected)
    if totals != expected:
        raise ValueError(f"event counts {dict(totals)} differ from {expected}")
    return selected


def check_events(before, after):
    if before != after:
        raise ValueError("ordered helper events changed")


def execute(args, folder, role, code, level, name):
    # Resolve the local benchmark import without enabling a module loader.
    source = folder / f"{role}-wrapped.luau"
    source.write_bytes(b"""local ran = false
local function require(_)
    return {runCode = function(work, name)
        assert(not ran)
        print("running", name)
        work()
        ran = true
    end}
end
""" + code + b"\nassert(ran)\n")
    program = source.with_suffix(".luaubc")
    program.write_bytes(compile_source(args.compiler, source, level, 1))
    driver = folder / "driver.luaubc"
    if not driver.exists():
        script = folder / "driver.luau"
        script.write_bytes(b'print("completed")\n')
        driver.write_bytes(compile_source(args.compiler, script, 1, 1))
    result = run([args.vm, program, driver]).splitlines()
    if result != [b"running\t" + name.encode(), b"completed"]:
        raise ValueError(f"{role} O{level} did not execute the benchmark exactly once")


def check(args, folder, dataset, expected_hash, expected):
    path = args.luau / "bench" / "tests" / (dataset + ".lua")
    original = path.read_bytes().replace(b"\r\n", b"\n")
    if digest(original) != expected_hash:
        raise ValueError("unexpected benchmark revision")
    data, labels = compile_labeled(args.compiler, args.labeled, path, 2, 1)
    before = selected_events(data, labels, expected)
    binary = folder / "input.luaubc"
    binary.write_bytes(data)
    source = run([args.lifter, binary, "--script-name", "tests/" + dataset + ".lua",
                  "--strict-no-synthetic-control", "--threads", "1"])
    output = folder / "output.luau"
    output.write_bytes(source)
    rebuilt, events = compile_labeled(args.compiler, args.labeled, output, 2, 1)
    check_events(before, selected_events(rebuilt, events, expected))
    for level in range(3):
        for role, code in (("original", original), ("rebuilt", source)):
            execute(args, folder, role, code, level, path.stem)
    return dict(helpers=expected, ordered_events=len(before), vm_runs=6,
                input_sha256=digest(data), output_sha256=digest(source),
                event_sha256=digest(json.dumps(before, separators=(",", ":")).encode()))


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    for name in ("luau", "compiler", "labeled", "vm", "lifter", "report"):
        parser.add_argument("--" + name, type=Path, required=True)
    args = parser.parse_args()
    results = {}
    for dataset, (fingerprint, helpers) in CASES.items():
        try:
            with tempfile.TemporaryDirectory() as temp:
                results[dataset] = check(args, Path(temp), dataset, fingerprint, helpers)
        except (OSError, RuntimeError, ValueError, subprocess.TimeoutExpired) as exc:
            results[dataset] = {"error": str(exc)}
        print(dataset, results[dataset], flush=True)
    args.report.parent.mkdir(parents=True, exist_ok=True)
    args.report.write_text(json.dumps(dict(schema=1, compiler=PIN, results=results), indent=2) + "\n",
                           encoding="utf-8")
    if any("error" in row for row in results.values()):
        raise SystemExit("record helper regression")


if __name__ == "__main__":
    main()
