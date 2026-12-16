#!/usr/bin/env python3
"""Check evaluation order when an inlined helper captures a caller cell.

Only generated cases run in the isolated Luau VM. The stock compiler sets
the expected observations. Its instrumented twin independently confirms
that the caller actually contains a copy of the helper.
"""
from __future__ import annotations

import argparse
from concurrent.futures import ThreadPoolExecutor
from itertools import product
import json
from pathlib import Path
import tempfile

from check_engine_calls import run
from inline_oracle import compile_labeled, digest


USES = {
    "tuple": "return x, result",
    "reverse": "return result, x",
    "sum": "return x + result",
    "diff": "return result - x",
    "callback": "return sink(x, result)",
    "early": "return sink(result, x)",
    "list": "return {x, result}",
    "fields": "return {first = x, second = result}",
    "guard": "if x == 2 then return x, result end\n    return -1, result",
    "index": "local a = {}\n    a[x] = result\n    return a[1], a[2]",
    "store": "local a = {}\n    a[result] = x\n    return a[result]",
    "invoke": "return (function(a, b) return a, b end)(x, result)",
    "twice": "local second = pick()\n    return x, result, second",
    "copy": "local y = x\n    return y, result",
    "later": "local y = result\n    x = x + 3\n    return x, y",
    "deferred": "local function observe() return x end\n    return observe(), result",
    "nested": "local function observe() return x, result end\n    return observe()",
}
WRITES = {"replace": "x = 2", "update": "x = x + 1", "read": "local seen = x"}
HEADS = {"anonymous": "pick = function()", "named": "function pick()"}
DRIVER = """local function log(...)
    local a = ...
    if type(a) == "table" then
        print(select("#", ...), a[1], a[2], a.first, a.second)
    else
        print(select("#", ...), ...)
    end
end
local function sink(...) return ... end
log(f(true, 10, sink))
log(f(false, 10, sink))
log(f(true, -3, sink))
log(f(false, -4, sink))
"""


def source(use, write, head):
    return f"""return function(test, base, sink)
    local x = 1
    local {HEADS[head]}
        {WRITES[write]}
        if test then
            return base + 3
        else
            return base + 4
        end
    end
    local result = pick()
    {USES[use]}
end
"""


def compile_file(compiler, path, opt, debug):
    result = path.with_suffix(".luaubc")
    result.write_bytes(run([compiler, "--binary", "--fflags=false", f"-O{opt}", f"-g{debug}", path]))
    return result


def check(case, args, root, driver):
    use, write, head, debug = case
    name = f"{use}-{write}-{head}-g{debug}"
    work = root / name
    work.mkdir()
    original = work / "input.luau"
    original.write_text(source(use, write, head), encoding="utf-8", newline="\n")
    raw, events = compile_labeled(args.compiler, args.labeled, original, 2, debug)
    if not any(e["helper"] == 0 for e in events):
        raise ValueError(f"{name} did not exercise a compiler-inlined pick")
    encoded = work / "input.luaubc"
    encoded.write_bytes(raw)
    expected = run([args.vm, encoded, driver])
    if not expected:
        raise ValueError(f"{name} has no observations")
    output = work / "output.luau"
    stats = work / "stats.json"
    restored = run([args.lifter, encoded, "--strict-no-synthetic-control", "--stats-json", stats])
    output.write_bytes(restored)
    script, = json.loads(stats.read_bytes())["scripts"]
    calls = script["reconstructed_calls"]["total"]
    if calls > len(events) or (debug == 1 and not calls):
        raise ValueError(f"{name} inferred {calls} calls for {len(events)} recorded sites")
    results = []
    for opt in range(3):
        actual = run([args.vm, compile_file(args.compiler, output, opt, debug), driver])
        results.append(dict(target=opt, actual=digest(actual), match=actual == expected))
        if actual != expected:
            print(f"{name} O{opt} expected {expected!r}, got {actual!r}")
    return dict(name=name, input=digest(raw), restored=digest(restored), events=events,
                inferred=calls, expected=digest(expected), results=results)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    for flag in ("compiler", "labeled", "lifter", "vm", "report"):
        parser.add_argument("--" + flag, type=Path, required=True)
    parser.add_argument("--workers", type=int, default=2, choices=range(1, 17))
    args = parser.parse_args()
    with tempfile.TemporaryDirectory() as temp:
        root = Path(temp)
        path = root / "driver.luau"
        path.write_text(DRIVER, encoding="utf-8", newline="\n")
        driver = compile_file(args.compiler, path, 1, 1)
        with ThreadPoolExecutor(args.workers) as pool:
            rows = list(pool.map(lambda case: check(case, args, root, driver),
                                 product(USES, WRITES, HEADS, range(3))))
    checks = [result["match"] for row in rows for result in row["results"]]
    args.report.parent.mkdir(parents=True, exist_ok=True)
    args.report.write_text(json.dumps(dict(schema=1, rows=rows), indent=2) + "\n", encoding="utf-8")
    print(f"Capture order {sum(checks)}/{len(checks)} observations matched")
    return int(not all(checks))


if __name__ == "__main__":
    raise SystemExit(main())
