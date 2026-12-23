#!/usr/bin/env python3
"""Offline Luau inlining labels. Never linked into the decompiler.

'prepare' copies a clean compiler checkout into a fresh directory and adds an
event at the compiler's successful inlining decision. PCs are pre-packing
intervals and are not treated as final instruction identities. 'check' always
pairs the labeled build with the independent, unmodified compiler.
"""
from __future__ import annotations

import argparse
import hashlib
import json
from pathlib import Path
import shutil
import subprocess
import tempfile

PIN = "c2ec0d4e5ca50796ba174a7565298f59aa572268"
SOURCE = Path("Compiler/src/Compiler.cpp")
DIGESTS = ("891a979f1abf1b9e78bf6a7c1eff833bac8946c182a5a9266a45330408c45582",  # PIN
           "ae73605942de49eeaaf2da2e79452ebe9b0cfc354d0f355fe779e54e6295fe01")  # release 0.751
FIELDS = ("owner", "lexical", "helper", "depth", "line", "column", "end_line",
          "end_column", "pc_before", "pc_after", "result_count")


def digest(raw: bytes) -> str:
    return hashlib.sha256(raw).hexdigest()


def patched(source: str) -> str:
    if digest(source.encode()) not in DIGESTS:
        raise ValueError(f"expected an unmodified Compiler.cpp from {PIN} or release 0.751")

    def after(anchor, insertion):
        nonlocal source
        if source.count(anchor) != 1:
            raise ValueError(f"unexpected compiler anchor: {anchor}")
        source = source.replace(anchor, anchor + insertion)

    after("#include <math.h>", "\n#include <cstdio>")
    after("    AstExprFunction* currentFunction = nullptr;", "\n    uint32_t auditFunctionId = 0;")
    after("        uint32_t fid = bytecode.beginFunction(uint8_t(self + func->args.size), func->vararg);", "\n        auditFunctionId = fid;")
    site = "        compileInlinedCall(expr, func, target, targetCount);"
    if source.count(site) != 1:
        raise ValueError("ambiguous inlining event")
    return source.replace(site, """        const unsigned auditStart = bytecode.getDebugPC();
        const unsigned auditDepth = unsigned(inlineFrames.size());
        const unsigned auditScope = inlineFrames.empty() ? auditFunctionId : functions.find(inlineFrames.back().func)->id;
        const unsigned auditCallee = fi->id;
""" + site + """
        std::fprintf(stderr, "TOVEK_INLINE %u %u %u %u %u %u %u %u %u %u %u\\n",
            unsigned(auditFunctionId), auditScope, auditCallee, auditDepth,
            unsigned(expr->location.begin.line+1), unsigned(expr->location.begin.column+1),
            unsigned(expr->location.end.line+1), unsigned(expr->location.end.column+1),
            auditStart, unsigned(bytecode.getDebugPC()), unsigned(targetCount));""")


def prepare(source: Path, destination: Path) -> None:
    if destination.resolve().is_relative_to(source.resolve()):
        raise ValueError("use a separate build tree outside the compiler")
    code = patched((source / SOURCE).read_text(encoding="utf-8"))
    shutil.copytree(source, destination, ignore=shutil.ignore_patterns(".git", "build"))
    (destination / SOURCE).write_bytes(code.encode())


def compile_labeled(compiler, labeled, path, opt, debug, fast_flags=("--fflags=false",)):
    flags = ["--binary", *fast_flags, f"-O{opt}", f"-g{debug}", path]
    stock, instrumented = [
        subprocess.run([exe, *flags], capture_output=True, timeout=45, check=True)
        for exe in (compiler, labeled)
    ]
    if not stock.stdout or stock.stdout[0] not in (9, 14) or stock.stdout != instrumented.stdout:
        raise ValueError(f"labels changed the execution input: {path}")
    events = []
    for line in instrumented.stderr.decode().splitlines():
        if not line.startswith("TOVEK_INLINE "):
            continue
        event = dict(zip(FIELDS, map(int, line.split()[1:]), strict=True))
        if min(event.values()) < 0 or event["pc_before"] > event["pc_after"]:
            raise ValueError(f"invalid event {event}")
        events.append(event)
    return stock.stdout, events


def check(compiler: Path, labeled: Path, report: Path):
    add = "local function add(x) return x + 1 end\n"
    examples = {
        "simple": add + "local function run(y) local r=add(y) return r end\nreturn {add=add,run=run}",
        "manual": add + "local function run(y) local r=y+1 return r end\nreturn {add=add,run=run}",
        "nested": add + "local function twice(x) return add(x) + add(x) end\n"
                        "local function run(y) local r=twice(y) return r end\nreturn {add=add,run=run,twice=twice}",
        "loop": add + "local function run(y) local r=0 for i=1,3 do r += add(y+i) end return r end\n"
                      "return {add=add,run=run}",
    }
    rows = []
    with tempfile.TemporaryDirectory() as tmp:
        for name, source in examples.items():
            for opt, debug, native, flat in [
                (2, 1, False, False), (2, 2, False, True), (2, 0, False, False),
                (1, 1, False, False), (1, 1, True, False), (0, 1, True, False),
            ]:
                text = ("--!native\n" if native else "") + (source.replace("\n", " ") if flat else source)
                path = Path(tmp, name + ".luau")
                path.write_bytes(text.encode())
                raw, events = compile_labeled(compiler, labeled, path, opt, debug)
                active = native or opt == 2
                expected = {"simple": 1, "manual": 0, "nested": 5, "loop": 3}[name] if active else 0
                if len(events) != expected:
                    raise ValueError(f"{name} O{opt} g{debug}: expected {expected} expansions, got {events}")
                if name == "nested" and active and sum(e["depth"] == 1 for e in events) != 2:
                    raise ValueError("nested calls lost their lexical scope")
                rows.append(dict(name=name, source=digest(text.encode()), bytecode=digest(raw),
                                 opt=opt, debug=debug, native=native, flat=flat, events=events))
    report.write_text(json.dumps(dict(schema=1, luau=PIN, stock=digest(compiler.read_bytes()),
                                       instrumented=digest(labeled.read_bytes()), rows=rows), indent=2) + "\n",
                      encoding="utf-8")
    print(f"{len(rows)} labeled inputs match the stock compiler")


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    commands = parser.add_subparsers(dest="command", required=True)
    setup = commands.add_parser("prepare")
    setup.add_argument("source", type=Path)
    setup.add_argument("destination", type=Path)
    test = commands.add_parser("check")
    for argument in ("compiler", "labeled", "report"):
        test.add_argument("--" + argument, type=Path, required=True)
    args = parser.parse_args()
    if args.command == "prepare":
        prepare(args.source, args.destination)
    else:
        check(args.compiler, args.labeled, args.report)
