#!/usr/bin/env python3
"""Run every fixture before and after decompilation and compare what it does.

For every `*.luau` under the fixture directory:

1. compile it with the official Luau compiler at -O0, -O1 and -O2, at each
   debug level asked for, as version 9, as the version 14 Roblox ships or as
   the version 100 of classes;
2. decompile the bytecode with the lifter;
3. compile the emitted source at O0 for syntax and at the level of the input
   for execution, with the same flags;
4. execute both with benchmark-vm and compare exit status, stdout and stderr
   without normalization. A fixture that is refused fails.

A companion prelude/<source filename> initializes external globals in a separate
chunk, before either input executes, always at O1/g1. Fixtures whose prelude puts
its own functions in place of the standard library's are decompiled with
`--preserve-builtin-arity`: by default the libraries are taken to be themselves.

check_deep_review.py covers all nine input/output optimization combinations.
"""
import argparse
import base64
import collections
import concurrent.futures
import json
import pathlib
import shutil
import subprocess
import sys
import tempfile

from roadmap_v2 import ROOT, compiler_flags

REPLACED = {"native_builtin_environment", "native_builtin_literal_arguments", "native_builtin_site_arguments"}
# What stands for control flow the source has no words for.
MARKERS = ("controlFlowState", "GenericForInit", "GenericForNext", "NumForInit", "goto ")


def compile_bytecode(args, source, optimization, debug):
    result = subprocess.run([args.compiler, "--binary", f"-O{optimization}", f"-g{debug}", *compiler_flags(args), str(source)],
                            capture_output=True, timeout=60)
    if result.returncode or not result.stdout or result.stdout[0] != args.bytecode_version:
        raise ValueError(f"does not compile to version {args.bytecode_version}: "
                         f"{(result.stderr or result.stdout[:200]).decode(errors='replace')[:300]}")
    return result.stdout


def observe(vm, first, then):
    result = subprocess.run([vm, str(first), str(then)], capture_output=True, timeout=8)
    return dict(exit_code=result.returncode,
                stdout=result.stdout.decode("utf-8", errors="surrogateescape"),
                stderr=result.stderr.decode("utf-8", errors="surrogateescape"))


def decompile(args, inputs, output, flags):
    """The reason for each input that has no output."""
    process = subprocess.run([args.lifter, "decompile-folder", str(inputs), str(output), "--key", "1", "--threads",
                              str(args.workers), "--verbose", *flags], capture_output=True, text=True, encoding="utf-8",
                             errors="replace")
    lines = process.stderr.splitlines()
    return {line[5:].removesuffix(".lua"): reason.strip()
            for line, reason in zip(lines, [*lines[1:], ""]) if line.startswith("FAIL ")}


def check(args, work, driver, case, reasons):
    """Compile the output of a case and run it beside the input."""
    name, source, opt, debug, bytecode, prelude, output = case
    row = dict(case=name, source=source.name, opt=opt, debug=debug, status="failed")
    try:
        text = output.read_text(encoding="utf-8") if output.is_file() else ""
        if not text.strip():
            raise ValueError(f"no output: {reasons.get(name, 'no reason given')}")
        for marker in MARKERS:
            if marker in text:
                raise ValueError(f"synthetic control flow: {marker!r}")
        compile_bytecode(args, output, 0, debug)
        rebuilt = work / "rebuilt" / f"{name}.luaubc"
        rebuilt.write_bytes(compile_bytecode(args, output, opt, debug))
        observed = [observe(args.vm, prelude, program) if prelude else observe(args.vm, program, driver)
                    for program in (bytecode, rebuilt)]
        row.update(input_observation=observed[0], rebuilt_observation=observed[1])
        if observed[0]["exit_code"] or observed[0] != observed[1]:
            raise ValueError("the output does something else")
        row["status"] = "passed"
    except (ValueError, OSError, subprocess.TimeoutExpired) as error:
        row["error"] = str(error)
    return row


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument("--compiler", required=True, help="luau-compile executable")
    parser.add_argument("--vm", required=True, help="benchmark-vm bytecode runner")
    parser.add_argument("--lifter", required=True, help="luau-lifter executable")
    parser.add_argument("--fixtures", type=pathlib.Path, default=ROOT / "docs/failure_fixtures/semantic_roundtrip")
    parser.add_argument("--bytecode-version", type=int, choices=(9, 12, 14, 100), default=9)
    parser.add_argument("--newest", action="store_true", help="a later Luau than the pinned one, with all its features on")
    parser.add_argument("--debug-level", type=int, action="append", choices=(0, 1, 2), help="default: 1")
    parser.add_argument("--workers", type=int, default=4)
    parser.add_argument("--keep", type=pathlib.Path, help="directory to keep the work tree in")
    args = parser.parse_args()
    # A relative executable path is not looked up reliably on every platform.
    for name in ("compiler", "vm", "lifter"):
        setattr(args, name, str(pathlib.Path(getattr(args, name)).resolve()))
    work = args.keep or pathlib.Path(tempfile.mkdtemp(prefix="tovek_rt_"))
    if work.exists():
        shutil.rmtree(work)
    for name in ("in", "in-replaced", "bytecode", "rebuilt", "prelude"):
        (work / name).mkdir(parents=True)

    empty = work / "driver.luau"
    empty.write_text("", encoding="utf-8")
    driver = work / "driver.luaubc"
    driver.write_bytes(compile_bytecode(args, empty, 0, 1))
    cases = []
    for source in sorted(args.fixtures.glob("*.luau")):
        prelude = args.fixtures / "prelude" / source.name
        first = None
        if prelude.is_file():
            first = work / "prelude" / f"{source.stem}.luaubc"
            first.write_bytes(compile_bytecode(args, prelude, 1, 1))
        kind = "-replaced" if source.stem in REPLACED else ""
        for debug in args.debug_level or [1]:
            for opt in (0, 1, 2):
                name = f"{source.stem}__O{opt}" + ("" if debug == 1 else f"g{debug}")
                raw = compile_bytecode(args, source, opt, debug)
                (work / f"in{kind}" / f"{name}.lua").write_bytes(base64.b64encode(raw))
                bytecode = work / "bytecode" / f"{name}.luaubc"
                bytecode.write_bytes(raw)
                cases.append((name, source, opt, debug, bytecode, first, work / f"out{kind}" / f"{name}.luau"))

    reasons = decompile(args, work / "in", work / "out", ["--strict-no-synthetic-control"])
    if any((work / "in-replaced").iterdir()):
        reasons |= decompile(args, work / "in-replaced", work / "out-replaced",
                             ["--strict-no-synthetic-control", "--preserve-builtin-arity"])
    with concurrent.futures.ThreadPoolExecutor(args.workers) as pool:
        rows = list(pool.map(lambda case: check(args, work, driver, case, reasons), cases))
    for row in rows:
        if row["status"] != "passed":
            print(f"[FAILED] {row['case']}: {row['error']}")
            if "rebuilt_observation" in row:
                print(f"--- original\n{row['input_observation']!r}\n--- decompiled\n{row['rebuilt_observation']!r}")
    status = dict(collections.Counter(row["status"] for row in rows))
    report = dict(schema_version=2, bytecode_version=args.bytecode_version, compiler_flags=compiler_flags(args),
                  summary=dict(total=len(rows), status=status), cases=rows)
    (work / "results.json").write_text(json.dumps(report, indent=2) + "\n", encoding="utf-8")
    print(f"semantic round-trip, version {args.bytecode_version}: {status} of {len(rows)}")
    if not args.keep:
        shutil.rmtree(work, ignore_errors=True)
    return int(not rows or status != {"passed": len(rows)})


if __name__ == "__main__":
    sys.exit(main())
