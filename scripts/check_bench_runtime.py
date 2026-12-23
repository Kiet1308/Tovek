#!/usr/bin/env python3
"""Run Luau's own benchmark programs before and after decompilation.

Each program is compiled at O0, O1 and O2, decompiled, and compiled again at the
same level. The isolated VM then runs both chunks with a seeded RNG, a counted
clock and recording wrappers around the standard libraries, so the comparison
covers the order, arguments and results of library calls (but not of those a
program that does the same may leave out or add) as well as printed output,
returned values and errors. Recording stops after CALL_LIMIT calls; a program
cut short there also runs to completion without the wrappers, where its own
checks, output and results are compared.
"""

from __future__ import annotations

import argparse
import base64
import collections
import concurrent.futures
import json
from pathlib import Path
import re
import subprocess
import tempfile
import time

CALL_LIMIT = 200_000
TIMEOUT = "benchmark runtime timeout"

# Roblox's name for a vector: a decompiler may write one so.
VECTOR3 = """Vector3 = {
    new = function(x, y, z) return vector.create(x or 0, y or 0, z or 0) end,
    zero = vector.create(0, 0, 0), one = vector.create(1, 1, 1),
    xAxis = vector.create(1, 0, 0), yAxis = vector.create(0, 1, 0), zAxis = vector.create(0, 0, 1),
}"""

DRIVER = r"""
local program = ...
local names, modules = { MODULES }, { select(2, ...) }
getfenv() -- drop cached imports and fastcalls, so the replacements below are used
VECTOR3
local rawprint, rawerror, rawpcall, rawtype, rawselect = print, error, pcall, type, select
local pack, unpack, byte = string.pack, string.unpack, string.byte
local bxor, rotate, mul = bit32.bxor, bit32.lrotate, math.fmod
local rawtostring, format, gsub, min, concat = tostring, string.format, string.gsub, math.min, table.concat
local hash, count, stopped = 17, 0, false

local function word(x)
    hash = bxor(rotate(hash, 5), x)
    hash = mul(hash * 48271 + 11, 4294967291)
end
local function mix(x)
    local kind = rawtype(x)
    if kind == "number" then
        if x ~= x then word(0x7ff8) return end
        local a, b = unpack("<I4I4", pack("<d", x))
        word(a) word(b)
    elseif kind == "string" then
        word(#x)
        for i = 1, min(#x, 64) do word(byte(x, i)) end
    elseif kind == "vector" then
        mix(x.x) mix(x.y) mix(x.z)
    elseif kind == "boolean" then
        word(x and 3 or 5)
    else
        word(#kind) word(byte(kind, 1))
    end
end
local function mixall(...)
    local n = rawselect("#", ...)
    word(n)
    for i = 1, min(n, 8) do mix((rawselect(i, ...))) end
    return ...
end
local function checkpoint(label)
    rawprint(format("%s calls=%d hash=%08x", label, count, hash))
end
local function wrap(name, fn)
    return function(...)
        if stopped then rawerror("stopped") end
        count += 1
        mix(name)
        mixall(...)
        if count % 10000 == 0 then
            checkpoint("at")
            if count >= LIMIT then stopped = true rawerror("stopped") end
        end
        return mixall(fn(...))
    end
end

-- Luau does not say in which order `next` and `pairs` visit a table. Here it is
-- numbers, strings, others: a table built in another way is the same table.
local rawpairs, rawnext, rawget, sort = pairs, next, rawget, table.sort
local rank = { number = 1, string = 2 }
local visits = setmetatable({}, { __mode = "k" }) -- table -> { its keys, key -> place }
local function before(a, b)
    local x, y = rank[rawtype(a)] or 3, rank[rawtype(b)] or 3
    return x < y or x == y and x < 3 and a < b
end
next = function(t, key)
    if key == nil then
        local keys, places = {}, {}
        for one in rawnext, t do keys[#keys + 1] = one end
        if #keys ~= #t then sort(keys, before) end
        for place, one in keys do places[one] = place end
        visits[t] = { keys, places }
    end
    local visit = visits[t]
    local place = if key == nil then 0 else visit and visit[2][key]
    if not place then return rawnext(t, key) end
    for i = place + 1, #visit[1] do
        local one = visit[1][i]
        local value = rawget(t, one)
        if value ~= nil then return one, value end
    end
    visits[t] = nil
    return nil
end
pairs = function(t)
    rawpairs(t) -- complains about what is no table
    return next, t, nil
end

-- Not recorded, as a program that does the same may make another number of them:
-- calls the compiler may work out itself (`foldBuiltin` in BuiltinFolding.cpp),
-- and those that only move a list, `{ f() }` and `table.pack(f())` alike.
local silent = {}
for library, names in {
    math = "abs acos asin atan2 atan ceil cosh cos deg exp floor fmod ldexp log10 log max min pow rad sinh sin sqrt tanh tan clamp sign round lerp isnan isinf isfinite",
    bit32 = "arshift band bnot bor bxor btest extract lrotate lshift replace rrotate rshift",
    string = "byte char len sub",
    vector = "create",
    table = "pack unpack move",
} do
    for name in string.gmatch(names, "%S+") do silent[library .. "." .. name] = true end
end

math.randomseed(20)
for _, library in if not TRACE then {} else { "math", "string", "table", "bit32", "buffer", "vector", "utf8" } do
    local original, copy = getfenv()[library], {}
    for key, value in original do
        local name = library .. "." .. key
        copy[key] = if rawtype(value) == "function" and not silent[name] then wrap(name, value) else value
    end
    getfenv()[library] = copy
end
if TRACE then tostring, tonumber = wrap("tostring", tostring), wrap("tonumber", tonumber) end
local ticks = 0
local function tick() ticks += 0.001 return ticks end
os = { clock = wrap("clock", tick), time = wrap("time", tick), date = os.date, difftime = os.difftime }
gcinfo, collectgarbage = function() return 0 end, function() return 0 end

local function show(...)
    if stopped then return end
    local out = {}
    for i = 1, rawselect("#", ...) do out[i] = rawtostring((rawselect(i, ...))) end
    rawprint("print " .. concat(out, "\t"))
    mixall(...)
end
print = show
local function finish(label, ok, ...)
    if stopped then return end
    local first = ...
    local kind = rawtype(first)
    -- Only a source position may differ between the two runs.
    local text = if kind == "string" then (gsub(first, "^[^\n]-:%d+: ", "")) elseif kind == "number" then first else kind
    mix(text)
    mixall(rawselect(2, ...))
    checkpoint(format("%s ok=%s %s", label, rawtostring(ok), rawtostring(text)))
end
local support = { runs = 1, extraRuns = 0 }
function support.runCode(f, name) finish("run " .. rawtostring(name), rawpcall(f)) end
support.runScriptCode = support.runCode
local loaded = { bench_support = support }
require = function(path)
    local name = string.match(path, "[^/]+$")
    if loaded[name] == nil then
        local index = table.find(names, name)
        if not index then rawerror("module not found: " .. name) end
        loaded[name] = modules[index]()
    end
    return loaded[name]
end
finish("chunk", rawpcall(program))
""".replace("VECTOR3", VECTOR3)


def run(command, timeout=60):
    return subprocess.run(command, capture_output=True, timeout=timeout)


def compile_chunk(compiler, source, output, level, debug=1):
    result = run([compiler, "--binary", "--fflags=false", f"-O{level}", f"-g{debug}", source])
    if result.returncode or not result.stdout or result.stdout[0] == 0:
        return (result.stderr or result.stdout).decode(errors="replace")[:300]
    output.write_bytes(result.stdout)
    return None


def requirements(path, seen):
    """Collect the sibling modules a program loads, by their unique stem."""
    for target in re.findall(r"""^[^\n]*?require\(["'](\.{1,2}/[^"']+)["']\)""", path.read_text(encoding="utf-8"), re.M):
        module = next((m for ext in (".luau", ".lua") if (m := path.parent / (target + ext)).is_file()), None)
        if module is None or module.stem == "bench_support" or seen.get(module.stem) == module.resolve():
            continue
        if module.stem in seen:
            raise ValueError(f"ambiguous module name {module}")
        seen[module.stem] = module.resolve()
        requirements(module, seen)
    return seen


def observe(vm, driver, chunks):
    start = time.monotonic()
    try:
        result = run([vm, "--chunks", driver, *chunks], timeout=15)
        lines, error = result.stdout, result.stderr.decode(errors="replace").strip()
    except subprocess.TimeoutExpired as stuck: # one library call can outlive the VM's own deadline
        lines, error = stuck.stdout or b"", TIMEOUT
    return lines.decode(errors="replace").splitlines(), error, time.monotonic() - start


def compare(vm, drivers, original, recovered, seen=None):
    """Return (status, recorded calls, first differing pair). `seen` keeps the
    runs of originals for a caller that compares one with many programs."""
    status, calls, difference, finished = compare_once(vm, drivers[0], original, recovered, seen)
    if status in ("pass", "timeout") and not finished:
        plain, _, difference, finished = compare_once(vm, drivers[1], original, recovered, seen)
        status = plain if plain != "timeout" else status
        status = "partial" if status == "pass" and not finished else status
    return status, calls, difference


def compare_once(vm, driver, original, recovered, seen=None):
    seen = {} if seen is None else seen
    key = (driver, *original)
    if key not in seen:
        seen[key] = observe(vm, driver, original)
    before, error, elapsed = seen[key]
    after, error2, _ = observe(vm, driver, recovered)
    finished = bool(before) and before[-1].startswith("chunk ")
    calls = max([int(m[1]) for line in before for m in re.finditer(r"calls=(\d+)", line)] or [0])
    shared = len(before)
    if TIMEOUT in error or TIMEOUT in error2 and elapsed > 2:
        # Compare what both reached in time. A quick program that now hangs fails.
        shared = min(len(before), len(after))
    elif error != error2 or len(before) != len(after):
        shared = max(len(before), len(after)) + 1
    pairs = [(a[i] if i < len(a) else e, b[i] if i < len(b) else f)
             for a, b, e, f in [(before, after, error, error2)] for i in range(shared)]
    difference = next((pair for pair in pairs if pair[0] != pair[1]), None)
    if difference is None:
        return ("pass" if shared else "timeout"), calls, None, finished
    again = observe(vm, driver, original)
    if again[0][:shared] != before[:shared]:
        return "unstable", calls, difference, finished
    return "fail", calls, difference, finished


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    for name in ("bench", "compiler", "lifter", "vm"):
        parser.add_argument("--" + name, type=Path, required=True)
    parser.add_argument("--report", type=Path)
    parser.add_argument("--keep", type=Path, help="retain the inputs, outputs and chunks here")
    parser.add_argument("--only", default="", help="select programs by path substring")
    parser.add_argument("--workers", type=int, default=8)
    parser.add_argument("--debug", type=int, default=1, choices=(0, 1, 2),
                        help="debug level of the decompiled programs (the recompiled output keeps 1)")
    args = parser.parse_args()
    files = [p for p in sorted(args.bench.rglob("*")) if p.suffix in (".lua", ".luau")
             and p.name != "bench_support.lua" and args.only in p.as_posix()]
    if not files:
        raise SystemExit("no benchmark programs selected")
    with tempfile.TemporaryDirectory() as temporary:
        work = args.keep or Path(temporary)
        work.mkdir(parents=True, exist_ok=True)
        label = lambda path: path.resolve().relative_to(args.bench.resolve()).with_suffix("").as_posix().replace("/", "__")
        modules, drivers = {}, {}
        for path in files:
            needed = requirements(path, {})
            modules[label(path)] = [label(module) for module in needed.values()]
            key = ", ".join(json.dumps(name) for name in needed)
            if key not in drivers:
                drivers[key] = []
                for trace in ("true", "false"):
                    source = work / f"driver{len(drivers)}-{trace}.luau"
                    text = DRIVER.replace("LIMIT", str(CALL_LIMIT)).replace("MODULES", key).replace("TRACE", trace)
                    source.write_text(text, encoding="utf-8")
                    drivers[key].append(source.with_suffix(".luaubc"))
                    if error := compile_chunk(args.compiler, source, drivers[key][-1], 1):
                        raise SystemExit(error)
            drivers[label(path)] = drivers[key]
        rows = []
        for level in range(3):
            chunks, output = work / f"O{level}", work / f"O{level}-out"
            chunks.mkdir(exist_ok=True)
            jobs = []
            for path in files:
                name = label(path)
                # Some programs intentionally need flags or syntax the pinned compiler rejects.
                chunk = chunks / (name + ".luaubc")
                if not compile_chunk(args.compiler, path, chunk, level, args.debug):
                    chunk.with_suffix(".lua").write_bytes(base64.b64encode(chunk.read_bytes()))
                    jobs.append(name)
            decompiled = run([args.lifter, "decompile-folder", chunks, output, "--key", "1"], timeout=600)
            if decompiled.returncode:
                raise SystemExit(decompiled.stderr.decode(errors="replace")[-2000:])

            def rebuild(name):
                return compile_chunk(args.compiler, output / (name + ".luau"), output / (name + ".luaubc"), level)

            def job(name):
                row = dict(program=name, level=level)
                if errors[name]:
                    return row | dict(status="fail", calls=0, difference=["recompile", errors[name]])
                before, after = ([folder / (part + ".luaubc") for part in (name, *modules[name])]
                                 for folder in (chunks, output))
                status, calls, difference = compare(args.vm, drivers[name], before, after)
                return row | dict(status=status, calls=calls, difference=difference)

            with concurrent.futures.ThreadPoolExecutor(args.workers) as pool:
                errors = dict(zip(jobs, pool.map(rebuild, jobs)))
                rows += pool.map(job, jobs)
    for row in rows:
        if row["status"] in ("fail", "unstable"):
            print(f"{row['status']} O{row['level']} {row['program']}: {row['difference']}")
    counts = collections.Counter(row["status"] for row in rows)
    print(dict(counts), "recorded calls:", sum(row["calls"] for row in rows))
    if args.report:
        args.report.write_text(json.dumps(rows, indent=1) + "\n", encoding="utf-8")
    if counts["fail"] or not counts["pass"]:
        raise SystemExit(1)


if __name__ == "__main__":
    main()
