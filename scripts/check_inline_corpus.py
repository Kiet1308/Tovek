#!/usr/bin/env python3
"""Replay the V3 helper corpus with stock Luau, compiler labels and the isolated VM.

Every case compiles twice. The lifter sees only the stock bytecode and
script name. A hit needs the correct prototype and a call to its binding
in the emitted AST. The permutation cases also require the exact vector
of caller parameter identities. Run from a clean directory with --keep
to retain the sources, bytecode, outputs and observations.
"""

from __future__ import annotations

import argparse
import base64
import collections
import concurrent.futures
import contextlib
import json
from pathlib import Path
import subprocess
import tempfile

from bytecode_roundtrip import parse_chunk
from inline_cases import Case, arity_rivals, corpus, erased_actuals, manual_expression, manual_store, unused_positions
from inline_oracle import PIN, compile_labeled, digest
from source_fidelity import parse_ast

LOCK = Path(__file__).resolve().parents[1] / "docs/engine-v3/inline-baseline.json"


def seal(rows):
    return digest(json.dumps(sorted(rows), separators=(",", ":")).encode())


def inventory():
    groups = collections.defaultdict(list)
    for case in corpus():
        groups[case.group].append(case)
    lock = json.loads(LOCK.read_bytes())
    if lock["schema"] != 1 or lock["compiler_commit"] != PIN or groups.keys() != lock["groups"].keys():
        raise ValueError("unexpected corpus or compiler revision")
    for group, cases in groups.items():
        expected = lock["groups"][group]
        signature = seal((c.name, c.source, c.driver, c.order) for c in cases)
        names = {case.name for case in cases}
        required = required_hits(expected, cases)
        if (len(names) != len(cases) or len(cases) != expected["count"]
                or signature != expected["source_sha256"]
                or sum(case.expected for case in cases) != expected["inlined"]
                or not required <= {case.name for case in cases if case.expected}):
            raise ValueError(f"corpus input lock failed for {group}")
    return groups, lock


def required_hits(expected, cases):
    required = expected["require"]
    return {c.name for c in cases} if required == "all" else set(required)


def run(command, timeout=45):
    proc = subprocess.run(command, capture_output=True, timeout=timeout)
    if proc.returncode:
        detail = proc.stderr.decode(errors="replace")[-500:]
        raise RuntimeError(f"{command[0]} exited {proc.returncode}: {detail}")
    return proc.stdout


def compile_source(compiler, path, opt, debug):
    return run([compiler, "--binary", "--fflags=false", f"-O{opt}", f"-g{debug}", path])


def build_drivers(work, compiler, cases):
    files = {}
    directory = work / "drivers"
    directory.mkdir()
    for case in cases:
        if case.driver in files:
            continue
        path = directory / f"{len(files)}.luau"
        path.write_bytes(case.driver.encode())
        result = path.with_suffix(".luaubc")
        result.write_bytes(compile_source(compiler, path, 1, 1))
        files[case.driver] = result
    return files


def original(args, work, case):
    directory = work / case.group
    path = directory / "original" / (case.name + ".luau")
    path.write_bytes(case.source.encode())
    data, events = compile_labeled(args.compiler, args.labeled, path, case.opt, case.debug)
    chunk = parse_chunk(data, 1)
    caller = chunk.main - 1
    if case.debug:
        for index, name in ((case.helper_id, case.helper), (caller, case.caller)):
            proto = chunk.protos[index]
            if not proto.name or chunk.strings[proto.name - 1] != name.encode():
                raise ValueError(f"unexpected prototype {index} in {path}")
    labels = [event for event in events if event["owner"] == caller and event["helper"] == case.helper_id]
    if len(labels) != case.expected:
        raise ValueError(f"unexpected compiler labels in {path}: {events}")
    path.with_suffix(".luaubc").write_bytes(data)
    (directory / "inputs" / (case.name + ".lua")).write_bytes(base64.b64encode(data))
    return dict(case=case.name, group=case.group, family=case.family, side=case.side,
                signature=digest(data), caller=caller, helper=case.helper_id, inlined=len(labels),
                events=events, vectors=case.vectors)


def mark_ambiguous(rows):
    # Include the filename, the only per-script input besides the bytes.
    # An O2 helper and its manually expanded twin can compile identically.
    # Even a successful VM comparison cannot identify the original source.
    by_input = collections.defaultdict(set)
    for row in rows:
        by_input[row["case"], row["signature"]].add(row["inlined"])
    for row in rows:
        row["ambiguous"] = len(by_input[row["case"], row["signature"]]) > 1


def check_lock(cases, rows, expected):
    if seal((r["case"], r["signature"]) for r in rows) != expected["bytecode_sha256"]:
        raise ValueError(f"stock bytecode drift in {cases[0].group}")
    if sum(r["ambiguous"] and r["inlined"] for r in rows) != expected["ambiguous_positives"]:
        raise ValueError(f"ambiguous input set changed in {cases[0].group}")


def calls_in_body(node):
    """The compiler event belongs to this activation, never a nested closure."""
    if isinstance(node, list):
        for child in node:
            yield from calls_in_body(child)
    elif isinstance(node, dict) and node.get("type") != "AstExprFunction":
        if node.get("type") == "AstExprCall":
            yield node
        for child in node.values():
            yield from calls_in_body(child)


# An argument the copy never read: the call passes nil for it.
UNSEEN = ("unseen",)


def argument_shape(node, parameters):
    """Compare the actuals used in the development programs, by binding.

    These examples use parameters, literal numbers and strings, field reads
    and independent callback invocations. Refuse unsupported operands, even
    when both versions would have returned the same placeholder.
    """
    kind = node["type"]
    if kind == "AstExprLocal":
        slot = parameters.get(node["local"]["location"])
        if slot is None:
            raise ValueError("argument reads a different binding")
        return "parameter", slot
    if kind == "AstExprConstantNumber":
        return "number", float(node["value"]).hex()
    if kind == "AstExprConstantString":
        return "string", node["value"]
    if kind == "AstExprIndexName" and node["op"] == ".":
        return "field", argument_shape(node["expr"], parameters), node["index"]
    if kind == "AstExprCall" and not node["self"]:
        return ("callback", argument_shape(node["func"], parameters),
                tuple(argument_shape(arg, parameters) for arg in node["args"]))
    if kind == "AstExprConstantNil":
        return UNSEEN
    if kind == "AstExprGroup":
        return "group", argument_shape(node["expr"], parameters)
    raise ValueError(f"unsupported argument shape {kind}")


def emitted_arguments(tree, case):
    """Resolve by declaration locations, so shadowing cannot satisfy the oracle."""
    declared = [s for s in tree["body"] if s["type"] == "AstStatLocalFunction"]
    helpers = [s["name"]["location"] for s in declared if s["name"]["name"] == case.helper]
    owners = [s["func"] for s in declared if s["name"]["name"] == case.caller]
    if len(helpers) != 1 or len(owners) != 1:
        raise ValueError("missing or ambiguous helper or caller declaration")
    owner = owners[0]
    arguments = {a["location"]: i for i, a in enumerate(owner["args"])}

    def location(node):
        while node["type"] == "AstExprGroup":
            node = node["expr"]
        return node["local"]["location"] if node["type"] == "AstExprLocal" else None

    calls = [node for node in calls_in_body(owner["body"]) if location(node["func"]) == helpers[0]]
    if len(calls) != 1:
        raise ValueError(f"expected one emitted call to the declared helper, found {len(calls)}")
    if case.order is None:
        return tuple(argument_shape(arg, arguments) for arg in calls[0]["args"])
    return tuple(arguments.get(location(arg)) for arg in calls[0]["args"])


def lines_tell(case):
    """On one line, or without lines, a copy looks like the same code written by hand."""
    return bool(case.debug) and "-flat-" not in case.group


def audit_claim(case: Case, row, stats, required):
    """Whether the call the case is about is back, so that its arguments can be compared."""
    total = stats["reconstructed_calls"]["total"]
    told = collections.Counter()
    for entry in stats["calls_by_owner"]:
        told[entry["owner"], entry["helper"]] += entry["calls"]
    if type(total) is not int or total != sum(told.values()) or any(calls < 1 for calls in told.values()):
        raise ValueError("claim is unaccounted for")
    copied = collections.Counter((event["owner"], event["helper"]) for event in row["events"])
    if lines_tell(case) and told - copied:
        raise ValueError("claimed a call where nothing was copied")
    found = told[row["caller"], row["helper"]]
    if lines_tell(case) and case.name in required and not found:
        raise ValueError("lost a previously verified recovery")
    return bool(found and row["inlined"])


def observe(args, work, drivers, case, row, stats, required):
    directory = work / case.group
    source = directory / "out" / (case.name + ".luau")
    target = directory / "rebuilt" / (case.name + ".luaubc")
    before = directory / "original" / target.name
    driver = drivers[case.driver]
    errors = []
    row.update(claims=stats["reconstructed_calls"]["total"], matched=False,
               audited=False, arguments=None, source_arguments=None)
    try:
        row["audited"] = audit_claim(case, row, stats, required)
        if row["audited"]:
            actual = emitted_arguments(parse_ast(args.ast, source), case)
            if case.order is not None:
                row["arguments"] = actual == case.order
                if not row["arguments"]:
                    raise ValueError(f"parameter order {actual} differs from {case.order}")
            else:
                original_tree = parse_ast(args.ast, before.with_suffix(".luau"))
                expected = emitted_arguments(original_tree, case)
                # One it never read may also stand before the call.
                row["source_arguments"] = len(actual) <= len(expected) and all(
                    a in (UNSEEN, b) for a, b in zip(actual, expected))
                if not row["source_arguments"]:
                    raise ValueError(f"argument expressions {actual} differ from {expected}")
    except (ValueError, KeyError, TypeError, RuntimeError, subprocess.TimeoutExpired) as error:
        errors.append(str(error))
    try:
        target.write_bytes(compile_source(args.compiler, source, case.opt, case.debug))
        original_vm = run([args.vm, before, driver])
        candidate_vm = run([args.vm, target, driver])
        row.update(original_vm=digest(original_vm), candidate_vm=digest(candidate_vm),
                   output_sha256=digest(source.read_bytes()))
        if len(original_vm.splitlines()) != case.vectors:
            raise ValueError("reference driver did not produce all observations")
        if candidate_vm != original_vm:
            raise ValueError("VM observations differ")
        row["matched"] = True
    except (OSError, RuntimeError, ValueError, subprocess.TimeoutExpired) as error:
        errors.append(str(error))
    row["errors"] = errors


def decompile(args, work, group, cases):
    directory = work / group
    report = directory / "stats.json"
    run([args.lifter, "decompile-folder", directory / "inputs", directory / "out",
         "--key", "1", "--threads", str(args.workers), "--strict-no-synthetic-control",
         "--stats-json", report], timeout=180)
    scripts = json.loads(report.read_bytes())["scripts"]
    stats = {Path(r["script"]).stem: r for r in scripts}
    if len(scripts) != len(cases) or set(stats) != {case.name for case in cases}:
        raise ValueError(f"unexpected, missing or duplicate decompilation in {group}")
    return stats


def check_controls(args, work, cases, index):
    """Compile independently, compare all bytes, and keep each control separate."""
    def verify(group, case, source, folder, labeled, *, equivalent=False):
        target = index[group, case.name]
        path = work / group / folder / (case.name + ".luau")
        path.parent.mkdir(parents=True, exist_ok=True)
        path.write_bytes(source.encode())
        raw, events = compile_labeled(args.compiler, args.labeled, path, case.opt, case.debug)
        original = work / group / "original" / (case.name + ".luaubc")
        if (len(events) != int(labeled)
                or any(e["owner"] != target["caller"] or e["helper"] != target["helper"] for e in events)
                or target["inlined"] != 1 or (not equivalent and target["claims"] != 0)
                or raw != original.read_bytes()
                or path.read_bytes() == original.with_suffix(".luau").read_bytes()):
            raise ValueError(f"{group}/{case.name}: failed control {folder}")
        return dict(group=group, case=case.name, source_sha256=digest(path.read_bytes()),
                    bytecode_sha256=digest(raw))

    stores, expressions, erased, positions = [], [], [], []
    for case in cases:
        for generate, folder, checks in ((manual_store, "alternate", stores),
                                         (manual_expression, "expression", expressions)):
            source = generate(case)
            if source is None:
                continue
            group = case.group.removesuffix("manual") + ("call" if case.order else "written")
            if not index[group, case.name]["ambiguous"]:
                # No line tells the twins apart, and the call does the same in both.
                checks.append(verify(group, case, source, folder, False, equivalent=True))
        for i, source in enumerate(erased_actuals(case)):
            # A call that leaves the unread argument out stands for every variant.
            erased.append(verify(case.group, case, source, f"unused-{i}", True, equivalent=True))
        for i, source in enumerate(unused_positions(case)):
            positions.append(verify(case.group, case, source, f"extra-{i}", True, equivalent=True))
    if (len(stores), len(expressions), len(erased), len(positions)) != (37, 6, 40, 12):
        raise ValueError("incomplete compiler counterexamples")
    return dict(additional_manual_stores=stores, additional_manual_expressions=expressions,
                erased_argument_variants=erased, unused_position_variants=positions)


def check_arity_rivals(args, work):
    """The event log is private. Identical inputs must not pick different helpers."""
    checks, bytes_seen, outputs = [], {}, {}
    for debug, index, text in arity_rivals():
        path = work / "arity" / str(debug) / str(index) / "rivals.luau"
        path.parent.mkdir(parents=True)
        path.write_bytes(text.encode())
        data, events = compile_labeled(args.compiler, args.labeled, path, 2, debug)
        expected = 0 if index == 0 else 1
        if [(e["owner"], e["helper"]) for e in events] != [(2, expected)]:
            raise ValueError("rival calls need distinct compiler witnesses")
        program = path.with_suffix(".luaubc")
        program.write_bytes(data)
        report = path.with_suffix(".json")
        output = run([args.lifter, program, "--script-name", path.name, "--strict-no-synthetic-control",
                      "--threads", "1", "--stats-json", report])
        row, = json.loads(report.read_bytes())["scripts"]
        claims = [entry["proto"] for entry in row["calls_by_helper"] for _ in range(entry["calls"])]
        # Both do what stands there, and one line tells neither.
        if claims not in ([], [0], [1]) or row["reconstructed_calls"]["total"] != len(claims):
            raise ValueError(f"wrong helper selected for arity rivals at g{debug}, case {index}")
        first = bytes_seen.setdefault(debug, data)
        if (data != first) != ((debug, index) == (2, 1)):
            raise ValueError("unexpected arity control bytecode")
        if outputs.setdefault(data, output) != output:
            raise ValueError("identical arity controls produced different source")
        checks.append(dict(debug=debug, variant=index, helper=expected, claims=claims,
                           input_sha256=digest(data), output_sha256=digest(output)))
    if len(checks) != 9:
        raise ValueError("incomplete arity rivals")
    return checks


def account_for_calls(rows, controls):
    """Attach independent explanations, retaining overlaps on a single input."""
    by_input = collections.defaultdict(list)
    for key, reason in (("additional_manual_stores", "manual_store"),
                        ("additional_manual_expressions", "manual_expression"),
                        ("erased_argument_variants", "erased_argument")):
        for slot in {(item["group"], item["case"]) for item in controls[key]}:
            by_input[slot].append(reason)
    counts = collections.Counter()
    for row in rows:
        if not row["inlined"]:
            continue
        evidence = by_input[row["group"], row["case"]]
        if row["ambiguous"]:
            evidence.insert(0, "paired_manual")
        row["ambiguity_evidence"] = evidence
        if row["audited"]:
            counts["recovered"] += 1
        elif any("manual" in reason for reason in evidence):
            counts["no_call_twin"] += 1
        elif evidence:
            counts["erased_only"] += 1
        else:
            counts["unexplained"] += 1
    return {key: counts[key] for key in ("recovered", "no_call_twin", "erased_only", "unexplained")}


def check(args, work):
    groups, lock = inventory()
    cases = [case for block in groups.values() for case in block]
    for group in groups:
        for name in ("original", "inputs", "rebuilt"):
            (work / group / name).mkdir(parents=True)
    drivers = build_drivers(work, args.compiler, cases)
    results = {}
    with concurrent.futures.ThreadPoolExecutor(args.workers) as pool:
        rows = list(pool.map(lambda case: original(args, work, case), cases))
        mark_ambiguous(rows)
        index = {(r["group"], r["case"]): r for r in rows}
        for group, block in groups.items():
            subset = [index[group, c.name] for c in block]
            expected = lock["groups"][group]
            check_lock(block, subset, expected)
            required = required_hits(expected, block)
            stats = decompile(args, work, group, block)
            tasks = [pool.submit(observe, args, work, drivers, case, row, stats[case.name], required)
                     for case, row in zip(block, subset, strict=True)]
            for task in tasks:
                task.result()
            results[group] = dict(count=len(subset), inlined=expected["inlined"],
                                  ambiguous=expected["ambiguous_positives"], v3=expected["v3_claims"],
                                  required=len(required), claims=sum(r["claims"] for r in subset),
                                  matched=sum(r["matched"] for r in subset),
                                  errors=sum(bool(r["errors"]) for r in subset))
            print(group, results[group], flush=True)
    controls = check_controls(args, work, cases, index)
    controls["arity_rivals"] = check_arity_rivals(args, work)
    controls["disposition"] = account_for_calls(rows, controls)
    keys = next(iter(results.values()))
    summary = {key: sum(group[key] for group in results.values()) for key in keys}
    for key in ("arguments", "source_arguments"):
        summary[key + "_checked"] = sum(row[key] is not None for row in rows)
        summary[key + "_correct"] = sum(row[key] is True for row in rows)
    audited = sum(row["audited"] for row in rows)
    if not summary["errors"] and summary["arguments_checked"] + summary["source_arguments_checked"] != audited:
        raise ValueError("missing argument audit for a reported call")
    tools = {k: digest(getattr(args, k).read_bytes()) for k in ("compiler", "labeled", "lifter", "vm", "ast")}
    return dict(schema=1, compiler=PIN, lock_sha256=digest(LOCK.read_bytes()), tools=tools,
                v3_revision=lock["v3_revision"], summary=summary, groups=results, rows=rows,
                **controls)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    for name in ("compiler", "labeled", "lifter", "vm", "ast", "report"):
        parser.add_argument("--" + name, required=True, type=Path)
    parser.add_argument("--workers", type=int, default=4)
    parser.add_argument("--keep", type=Path, help="new directory for retained test artifacts")
    args = parser.parse_args()
    if not 1 <= args.workers <= 32:
        parser.error("expected 1 to 32 workers")
    if args.keep:
        args.keep.mkdir(parents=True)
    root = contextlib.nullcontext(args.keep) if args.keep else tempfile.TemporaryDirectory()
    with root as directory:
        report = check(args, Path(directory))
    args.report.parent.mkdir(parents=True, exist_ok=True)
    args.report.write_text(json.dumps(report, indent=2) + "\n", encoding="utf-8")
    print(report["summary"])
    if report["summary"]["errors"]:
        raise SystemExit("inline corpus regression")


if __name__ == "__main__":
    main()
