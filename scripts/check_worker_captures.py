#!/usr/bin/env python3
"""Execute generated Luau closures on both sides of a Worker round trip.

Changing the number of unused parent registers shifts the IDs of incoming
cells. A 32-bit index must never make those cells alias a temporary in a
different 64-bit ID segment. Only generated inputs are executed.
"""
from __future__ import annotations

import argparse
import base64
from concurrent.futures import ThreadPoolExecutor
from itertools import product
import json
from pathlib import Path
import subprocess
import tempfile

from inline_oracle import digest

RUNTIME = Path(__file__).with_name("check_worker_runtime.mjs")
PADDING = (0, 1, 2, 3, 5, 8, 12)
PICK = """function()
        x = 2
        if test then return base + 3 else return base + 4 end
    end"""
CASES = {
    "escape": (f"""local function pick{PICK.removeprefix('function')}
    return pick, function() return x end""",
               "local p, x = f(TEST, 10)\nprint(x(), p(), x(), p(), x())"),
    "reuse": (f"""local function pick{PICK.removeprefix('function')}
    local r = pick()
    return x, r, pick""",
              "local x, y, p = f(TEST, 10)\nprint(x, y, p(), p())"),
    "direct": ("return " + PICK, "local p = f(TEST, 10)\nprint(p(), p())"),
    "increment": ("""return function()
        x += 1
        if test then return x, base + 3 else return x, base + 4 end
    end""", "local p = f(TEST, 10)\nprint(p())\nprint(p())"),
    "swap": ("""return function(y)
        local prev = x
        x = y
        if test then return prev, base + 3 else return prev, base + 4 end
    end""", "local p = f(TEST, 10)\nprint(p(25))\nprint(p(12))"),
    "default": ("""return function(y)
        if test then x = y or base end
        return base, x, test
    end""", "local p = f(TEST, 10)\nprint(p(25))\nprint(p(12))"),
}


def program(shape, padding):
    params = "".join(f", pad{i}" for i in range(padding))
    return f"""return function(test, base{params})
    local x = 1
    {CASES[shape][0]}
end
"""


def compile_source(compiler, path, source, opt, debug):
    path.write_text(source, encoding="utf-8", newline="\n")
    result = subprocess.run([compiler, "--binary", "--fflags=false", f"-O{opt}", f"-g{debug}", path],
                            capture_output=True, timeout=30, check=True)
    if not result.stdout or result.stdout[0] != 9:
        raise ValueError(f"invalid compiler output for {path.name}")
    out = path.with_suffix(".luaubc")
    out.write_bytes(result.stdout)
    return out


def observe(vm, bytecode, driver):
    result = subprocess.run([vm, bytecode, driver], capture_output=True, timeout=15)
    return result.returncode, result.stdout, result.stderr


def restore(args, root, queries):
    path = root / "inputs.json"
    path.write_text(json.dumps(queries), encoding="utf-8")
    command = ["node", RUNTIME, args.bundle, args.runtime, path]
    res = subprocess.run(command, capture_output=True, timeout=240)
    if res.returncode:
        raise RuntimeError(res.stderr.decode("utf-8", errors="replace")[-1800:])
    prefix = b"TOVEK_CAPTURE "
    rows = [json.loads(line[len(prefix):]) for line in res.stdout.splitlines() if line.startswith(prefix)]
    if [row[0] for row in rows] != [item["id"] for item in queries]:
        raise ValueError("Worker response order or coverage differs")
    return dict(rows)


def run_suite(args, pool, root):
    drivers = {}
    for name, (_, call) in CASES.items():
        code = "".join(f"do\n{call.replace('TEST', test)}\nend\n" for test in ("true", "false"))
        drivers[name] = compile_source(args.compiler, root / f"{name}.luau", code, 1, 1)

    def prepare(case):
        name, count, opt, debug = case
        key = f"{name}-r{count}-O{opt}g{debug}"
        folder = root / key
        folder.mkdir()
        bytecode = compile_source(args.compiler, folder / "input.luau", program(name, count), opt, debug)
        code, expected, errors = observe(args.vm, bytecode, drivers[name])
        if code or not expected:
            raise ValueError(f"{key} failed input observation {errors!r}")
        return key, name, bytecode.read_bytes(), expected

    programs = list(pool.map(prepare, product(CASES, PADDING, range(3), range(3))))
    restored = restore(args, root, [
        dict(id=key, encoded_bytecode=base64.b64encode(data).decode("ascii"))
        for key, _, data, _ in programs
    ])

    def compare(entry):
        key, name, bytecode, expected = entry
        output = restored[key]
        results = []
        for level in range(3):
            raw = compile_source(args.compiler, root / key / "output.luau", output, level, 1)
            code, actual, errors = observe(args.vm, raw, drivers[name])
            match = not code and expected == actual
            if not match:
                print(f"{key} O{level} expected {expected!r}, got {actual!r} {errors[:160]!r}")
            results.append(dict(level=level, match=match, code=code, actual=digest(actual)))
        return dict(name=key, input=digest(bytecode), source=digest(output.encode()),
                    expected=digest(expected), results=results)

    return list(pool.map(compare, programs))


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    for flag in ("compiler", "vm", "bundle", "runtime", "report"):
        parser.add_argument("--" + flag, type=Path, required=True)
    parser.add_argument("--workers", type=int, default=2, choices=range(1, 17))
    args = parser.parse_args()
    with tempfile.TemporaryDirectory() as temp, ThreadPoolExecutor(args.workers) as pool:
        rows = run_suite(args, pool, Path(temp))
    checks = [c["match"] for r in rows for c in r["results"]]
    args.report.parent.mkdir(parents=True, exist_ok=True)
    args.report.write_text(json.dumps(dict(schema=1, rows=rows), indent=2) + "\n", encoding="utf-8")
    print(f"Wasm captures {sum(checks)}/{len(checks)} observations matched")
    return int(not all(checks))


if __name__ == "__main__":
    raise SystemExit(main())
