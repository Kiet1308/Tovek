#!/usr/bin/env python3
"""Equivalence-modulo-inputs fuzzing on real programs.

A grammar only makes the shapes its author thought of; real programs hold the
idioms a decompiler meets. This takes Luau's benchmark programs and changes
them so that what they print cannot change while their bytecode does (the EMI
idea of Le et al., PLDI 2014, done by insertion):

* ``dead-copy``: ``if DIX_OFF then <an earlier statement of the block> end``
  before a statement: a branch the structurer must place, code it never runs.
* ``dead-exit``: ``if DIX_OFF then break end`` (or ``continue``, ``return``)
  before a statement of a loop or function body: one more way out.
* ``one-pass``: ``repeat <statement> until not DIX_OFF`` around a statement
  that declares nothing and breaks out of no loop of its own.
* ``guard``: ``if not DIX_OFF then <statement> end`` around such a statement.
* ``helper``: an expression moved into a local function of its free locals,
  called in its place. Luau -O2 inlines the function back: a de-inliner must
  find the copy, or keep its code.

``DIX_OFF`` is a global the programs never set: nil when they run, unknown to
the compiler. Every mutant is run before it is used; one that prints otherwise
than its program (a position in a message, a line in a traceback) is dropped.
The reference of a mutant is its own run, which equals the program's.

A failure is reduced to the fewest operators, in the order they were applied,
that still fail. ``mutants`` is the library entry point (``dix.py`` uses it).
"""
from __future__ import annotations

import argparse
import collections
import concurrent.futures
import json
import os
from pathlib import Path
import random
import shutil
import subprocess
import sys
import tempfile
import time

from check_bench_runtime import CALL_LIMIT, DRIVER, compare, compile_chunk, requirements
from source_fidelity import parse_ast

VERSION = "emi-insert-v1"
OFF = "DIX_OFF"
LOOPS = ("AstStatFor", "AstStatForIn", "AstStatWhile", "AstStatRepeat")
DECLARATIONS = ("AstStatLocal", "AstStatLocalFunction", "AstStatTypeAlias", "AstStatTypeFunction",
                "AstStatDeclareGlobal", "AstStatDeclareFunction", "AstStatDeclareClass", "AstStatDeclareExternType")
LAST = ("AstStatReturn", "AstStatBreak", "AstStatContinue")
EXPRESSIONS = ("AstExprBinary", "AstExprUnary", "AstExprCall", "AstExprIndexName", "AstExprIndexExpr",
               "AstExprIfElse")


def span(node, starts):
    """Byte offsets of a node, from its `line,col - line,col` location."""
    first, last = node["location"].split(" - ")
    (a, b), (c, d) = (map(int, first.split(",")), map(int, last.split(",")))
    return starts[a] + b, starts[c] + d


def line_starts(data):
    starts = [0]
    for index, byte in enumerate(data):
        if byte == 10:
            starts.append(index + 1)
    return starts


def blocks(root):
    """(block, in a loop, loop that takes `continue`, in a function) of every
    statement list."""
    found = []

    def visit(node, loop, resume, function):
        if isinstance(node, list):
            for item in node:
                visit(item, loop, resume, function)
            return
        if not isinstance(node, dict):
            return
        kind = node.get("type")
        if kind == "AstStatBlock":
            found.append((node, loop, resume, function))
            for statement in node["body"]:
                visit(statement, loop, resume, function)
            return
        if kind == "AstExprFunction":
            visit(node.get("body"), False, False, True)
            return
        if kind in LOOPS:
            for key, value in node.items():
                # A `continue` may skip a local the `until` reads: none there.
                visit(value, True, kind != "AstStatRepeat", function) if key == "body" else visit(value, loop, resume, function)
            return
        for value in node.values():
            visit(value, loop, resume, function)

    visit(root, False, False, False)
    return found


def contains(node, kinds, *, stop=("AstExprFunction",)):
    """Whether `node` holds one of `kinds` outside the nodes `stop` names."""
    if isinstance(node, list):
        return any(contains(item, kinds, stop=stop) for item in node)
    if not isinstance(node, dict):
        return False
    if node.get("type") in kinds:
        return True
    if node.get("type") in stop:
        return False
    return any(contains(value, kinds, stop=stop) for value in node.values())


def leaves_loop(statement):
    """A `break` or `continue` that belongs to a loop around the statement."""
    def visit(node, inner):
        if isinstance(node, list):
            return any(visit(item, inner) for item in node)
        if not isinstance(node, dict):
            return False
        kind = node.get("type")
        if kind in ("AstStatBreak", "AstStatContinue") and not inner:
            return True
        if kind == "AstExprFunction":
            return False
        return any(visit(value, inner or (kind in LOOPS and key == "body")) for key, value in node.items())
    return visit(statement, False)


def expressions(statement):
    """Expressions of a statement a helper can compute: outside functions, not
    stored into, without `...` or a function of their own."""
    found = []

    def visit(node, target):
        if isinstance(node, list):
            for item in node:
                visit(item, target)
            return
        if not isinstance(node, dict):
            return
        kind = node.get("type")
        if kind == "AstExprFunction":
            return
        if kind in EXPRESSIONS and not target and not contains(node, ("AstExprVarargs", "AstExprFunction"), stop=()):
            found.append(node)
        for key, value in node.items():
            # The callee of `a:b()` is no value of its own.
            stored = (target or (kind == "AstStatAssign" and key == "vars") or (kind == "AstStatCompoundAssign" and key == "var")
                      or (kind == "AstExprCall" and key == "func" and node.get("self")))
            if stored and isinstance(value, dict) and kind == "AstExprCall":
                for inner in value.values():
                    visit(inner, False)
                continue
            visit(value, stored)

    visit(statement, False)
    return found


def free_locals(node):
    """The locals an expression reads, in order: none is declared inside it."""
    names = []

    def visit(item):
        if isinstance(item, list):
            for value in item:
                visit(value)
        elif isinstance(item, dict):
            if item.get("type") == "AstExprLocal" and item["local"]["name"] not in names:
                names.append(item["local"]["name"])
            for value in item.values():
                visit(value)

    visit(node)
    return names


def indent_of(data, offset):
    start = data.rfind(b"\n", 0, offset) + 1
    prefix = data[start:offset]
    return prefix if not prefix.strip() else None


def operate(data, tree, rng, counter):
    """Apply one operator; returns (new data, description) or None."""
    starts = line_starts(data)
    sites = [entry for entry in blocks(tree) if entry[0]["body"]]
    if not sites:
        return None
    block, loop, resume, function = rng.choice(sites)
    body = block["body"]
    index = rng.randrange(len(body))
    statement = body[index]
    begin, end = span(statement, starts)
    indent = indent_of(data, begin)
    newline = b"\n" + indent if indent is not None else b" "
    operator = rng.choice(("dead-copy", "dead-exit", "one-pass", "guard", "helper", "helper"))
    kind = statement.get("type")
    if operator == "dead-copy":
        donors = [s for s in body[:index] if s.get("type") not in DECLARATIONS[2:] and s.get("type") not in LAST]
        if not donors:
            return None
        a, b = span(rng.choice(donors), starts)
        text = b"if " + OFF.encode() + b" then " + data[a:b] + b" end"
        return data[:begin] + text + newline + data[begin:], f"dead-copy at {statement['location']}"
    if operator == "dead-exit":
        exits = (["break"] if loop else []) + (["continue"] if resume else []) + ["return"]
        word = rng.choice(exits)
        text = f"if {OFF} then {word} end".encode()
        return data[:begin] + text + newline + data[begin:], f"dead-exit {word} at {statement['location']}"
    if operator in ("one-pass", "guard"):
        if kind in DECLARATIONS or kind in LAST or kind == "AstStatFunction":
            return None
        if operator == "one-pass" and leaves_loop(statement):
            return None
        inner = data[begin:end]
        text = (b"repeat " + inner + b" until not " + OFF.encode() if operator == "one-pass"
                else b"if not " + OFF.encode() + b" then " + inner + b" end")
        return data[:begin] + text + data[end:], f"{operator} at {statement['location']}"
    # helper
    candidates = expressions(statement)
    if not candidates:
        return None
    expression = rng.choice(candidates)
    a, b = span(expression, starts)
    names = free_locals(expression)
    counter[0] += 1
    name = f"dixHelper{counter[0]}"
    parameters = ", ".join(names)
    definition = f"local function {name}({parameters}) return ".encode() + data[a:b] + b" end"
    call = f"{name}({parameters})".encode()
    changed = data[:a] + call + data[b:]
    return changed[:begin] + definition + newline + changed[begin:], f"helper {name} at {expression['location']}"


def mutants(source, ast, rng, operators, *, attempts=40):
    """`source` changed by up to `operators` operators: [(text, description)]
    after each, the AST checked after each step. `ast` is luau-ast."""
    steps, data, counter = [], source, [0]
    with tempfile.TemporaryDirectory(prefix="dix_emi_") as temporary:
        path = Path(temporary) / "mutant.luau"
        for _ in range(attempts):
            if len(steps) >= operators:
                break
            path.write_bytes(data)
            try:
                tree = parse_ast(ast, path)
            except (ValueError, OSError, subprocess.SubprocessError):
                break
            result = operate(data, tree, rng, counter)
            if result is None:
                continue
            candidate, description = result
            path.write_bytes(candidate)
            try:
                parse_ast(ast, path)
            except (ValueError, OSError, subprocess.SubprocessError):
                continue
            data = candidate
            steps.append((data, description))
    return steps


class Program:
    """A benchmark program with its modules and drivers at one profile."""

    def __init__(self, args, path, work):
        self.path, self.work = path, work
        self.label = path.resolve().relative_to(args.bench.resolve()).with_suffix("").as_posix().replace("/", "__")
        self.modules = requirements(path, {})
        names = ", ".join(json.dumps(name) for name in self.modules)
        self.drivers = []
        for trace in ("true", "false"):
            source = work / f"driver-{trace}.luau"
            source.write_text(DRIVER.replace("LIMIT", str(CALL_LIMIT)).replace("MODULES", names).replace("TRACE", trace),
                              encoding="utf-8", newline="\n")
            if error := compile_chunk(args.compiler, source, source.with_suffix(".luaubc"), 1):
                raise RuntimeError(error)
            self.drivers.append(source.with_suffix(".luaubc"))

    def chunks(self, args, level, debug):
        """The bytecode of the modules at one profile, or None."""
        result = []
        for name, module in self.modules.items():
            chunk = self.work / f"module-{name}-O{level}g{debug}.luaubc"
            if not chunk.exists() and compile_chunk(args.compiler, module, chunk, level, debug):
                return None
            result.append(chunk)
        return result


def decompile(tool, chunk, output, timeout, folder=None):
    """Run a decompiler command on one chunk, in `folder`: (status, seconds)."""
    command = [part.replace("{input}", str(chunk)).replace("{output}", str(output)) for part in tool]
    if not any("{input}" in part for part in tool):
        command.append(str(chunk))
    env = {key: value for key, value in os.environ.items() if not key.upper().startswith("MEDAL_")}
    env["RAYON_NUM_THREADS"] = "1"
    start = time.perf_counter()
    try:
        result = subprocess.run(command, capture_output=True, timeout=timeout, env=env, cwd=folder)
    except subprocess.TimeoutExpired:
        return "timeout", time.perf_counter() - start
    seconds = time.perf_counter() - start
    if not any("{output}" in part for part in tool):
        output.write_bytes(result.stdout)
    if result.returncode != 0:
        return "error", seconds
    if not output.exists() or not output.read_bytes().strip():
        return "empty", seconds
    return "output", seconds


def check(args, program, text, level, debug, directory):
    """One mutant at one profile: (status, detail)."""
    directory.mkdir(parents=True, exist_ok=True)
    modules = program.chunks(args, level, debug)
    if modules is None:
        return "invalid", "module does not compile"
    original = directory / "original.luaubc"
    if compile_chunk(args.compiler, program.path, original, level, debug):
        return "invalid", "program does not compile"
    source = directory / (program.label + ".luau")
    source.write_bytes(text)
    chunk = directory / "input.luaubc"
    if compile_chunk(args.compiler, source, chunk, level, debug):
        return "invalid", "mutant does not compile"
    status, _, difference = compare(args.vm, program.drivers, [original, *modules], [chunk, *modules])
    if status != "pass":
        return "invalid", f"mutant prints otherwise ({status}): {difference}"
    output = directory / "output.luau"
    state, _ = decompile(args.tool, chunk, output, args.timeout)
    if state != "output":
        return "failed", f"decompile {state}"
    rebuilt = directory / "output.luaubc"
    if error := compile_chunk(args.compiler, output, rebuilt, level, 1):
        return "failed", f"recompile: {error[:200]}"
    status, _, difference = compare(args.vm, program.drivers, [chunk, *modules], [rebuilt, *modules])
    if status == "pass":
        return "passed", None
    return ("unstable" if status == "unstable" else "failed"), f"{status}: {difference}"


def fuzz_program(args, path, seed):
    rng = random.Random(seed)
    work = args.work / f"seed{seed}"
    work.mkdir(parents=True, exist_ok=True)
    rows = []
    try:
        program = Program(args, path, work)
        source = path.read_bytes()
        for variant in range(args.variants):
            steps = mutants(source, args.ast, rng, rng.randint(2, args.operators))
            if not steps:
                continue
            level, debug = rng.choice(args.profile_list)
            directory = work / f"v{variant}-O{level}g{debug}"
            status, detail = check(args, program, steps[-1][0], level, debug, directory)
            row = dict(program=program.label, seed=seed, variant=variant, opt=level, debug=debug,
                       operators=[d for _, d in steps], status=status, detail=detail)
            if status == "failed":
                # The fewest operators, applied in order, that still fail.
                for count in range(1, len(steps) + 1):
                    smaller, _ = check(args, program, steps[count - 1][0], level, debug, directory / f"reduce{count}")
                    if smaller == "failed":
                        (directory / "reduced.luau").write_bytes(steps[count - 1][0])
                        row["reduced_operators"] = row["operators"][:count]
                        break
            else:
                shutil.rmtree(directory, ignore_errors=True)
            rows.append(row)
    except RuntimeError as error:
        rows.append(dict(program=path.name, seed=seed, status="invalid", detail=str(error)[:300]))
    if all(row["status"] != "failed" for row in rows):
        shutil.rmtree(work, ignore_errors=True)
    return rows


def main():
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    for name in ("bench", "compiler", "vm", "ast"):
        parser.add_argument(f"--{name}", type=Path, required=True)
    parser.add_argument("--tool", required=True, help="decompiler command; {input}/{output} placeholders, stdout if no {output}")
    parser.add_argument("--seed", type=int, default=1)
    parser.add_argument("--variants", type=int, default=2, help="mutants of each program")
    parser.add_argument("--operators", type=int, default=6, help="most operators in a mutant")
    parser.add_argument("--profiles", default="2:1,2:0,1:1,0:1", help="opt:debug profiles drawn from")
    parser.add_argument("--only", default="", help="programs whose path holds this")
    parser.add_argument("--workers", type=int, default=max(1, (os.cpu_count() or 2) // 2))
    parser.add_argument("--timeout", type=float, default=30)
    parser.add_argument("--work", type=Path, required=True)
    parser.add_argument("--report", type=Path, required=True)
    args = parser.parse_args()
    for name in ("bench", "compiler", "vm", "ast"):
        setattr(args, name, getattr(args, name).resolve(strict=True))
    args.tool = args.tool.split()
    args.profile_list = [tuple(map(int, item.split(":"))) for item in args.profiles.split(",")]
    args.work = args.work.resolve()
    args.work.mkdir(parents=True, exist_ok=True)
    files = [p for p in sorted(args.bench.rglob("*")) if p.suffix in (".lua", ".luau")
             and p.name != "bench_support.lua" and args.only in p.as_posix()]
    jobs = [(path, args.seed * 1_000_003 + index) for index, path in enumerate(files)]
    rows = []
    with concurrent.futures.ThreadPoolExecutor(args.workers) as pool:
        for result in pool.map(lambda job: fuzz_program(args, *job), jobs):
            rows += result
            for row in result:
                if row["status"] == "failed":
                    print(f"FAIL {row['program']} O{row['opt']}g{row['debug']} {row.get('reduced_operators')}: "
                          f"{str(row['detail'])[:300]}", flush=True)
    summary = dict(collections.Counter(row["status"] for row in rows))
    operators = collections.Counter(d.split(" ")[0] for row in rows if row["status"] == "passed" for d in row["operators"])
    report = dict(schema_version=1, generator=VERSION, seed=args.seed, summary=summary,
                  operators_in_passing_mutants=dict(operators), rows=rows,
                  limitations="Insertions only; a mutant that prints otherwise than its program is dropped, "
                              "not scored. Modules stay as compiled; only the program is decompiled.")
    args.report.parent.mkdir(parents=True, exist_ok=True)
    args.report.write_text(json.dumps(report, indent=1) + "\n", encoding="utf-8", newline="\n")
    print(json.dumps(summary))
    return int(summary.get("failed", 0) > 0)


if __name__ == "__main__":
    sys.exit(main())
