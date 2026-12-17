#!/usr/bin/env python3
"""Run pinned Roact specs against original and reconstructed module bytecode."""

import argparse
from collections import Counter
import json
from pathlib import Path
import subprocess
import tempfile

from check_inline_corpus import compile_source, run
from inline_oracle import PIN, digest
from roadmap_v2 import ROOT, fixture_path, sha256


# These suites need actual Roblox services or instances.
ROBLOX_ONLY = frozenset({"RobloxRenderer.spec", "SingleEventManager.spec", "createContext.spec",
                         "forwardRef.spec", "getDefaultInstanceProperty.spec"})
DRIVER = ROOT / "scripts/benchmark_vm/roact.luau"
TRACE_SHA256 = "1c2c677bda80a01a80cf482c3c40dfb5745ff659bd3b0b7ac0316f5401ccf7ef"


def sources(vendor, manifest, *, specs):
    data = json.loads(manifest.read_text(encoding="utf-8"))
    if (data["compiler_commit"] != PIN or data["compiler_flags"] != ["--fflags=false"]
            or data["debug_level"] != 1 or data["optimization_levels"] != [0, 1, 2]):
        raise ValueError("unexpected Roact compiler profile")
    files = {}
    for item in data["sources"]:
        relative = item["file"]
        if item["repo"] != "roact" or not relative.startswith("src/"):
            continue
        path = fixture_path(vendor / "roact", relative)
        key = relative[4:-4]
        if (not relative.endswith(".lua") or key.endswith(".spec") != specs or key in files
                or sha256(path) != item["source_sha256"]):
            raise ValueError(f"unexpected or modified Roact source {relative}")
        files[key] = path
    if specs:
        for key in ROBLOX_ONLY:
            del files[key]
    if len(files) != 37:
        raise ValueError("incomplete Roact source set")
    return dict(sorted(files.items()))


def build_pair(args, folder, key, source, opt):
    folder.mkdir()
    before = folder / "original.luaubc"
    after = folder / "rebuilt.luaubc"
    output = folder / "output.luau"
    before.write_bytes(compile_source(args.compiler, source, opt, 1))
    output.write_bytes(run([args.lifter, before, "--strict-no-synthetic-control",
                            "--script-name", f"src/{key}.lua", "--threads", "1"]))
    after.write_bytes(compile_source(args.compiler, output, opt, 1))
    return before, after, dict(input_sha256=sha256(before), output_sha256=sha256(output),
                               rebuilt_sha256=sha256(after))


def build_driver(compiler, folder, paths):
    source = folder / "driver.luau"
    labels = ", ".join(json.dumps(key) for key in paths)
    source.write_bytes(("local paths = {" + labels + "}\n").encode() + DRIVER.read_bytes())
    binary = folder / "driver.luaubc"
    binary.write_bytes(compile_source(compiler, source, 1, 1))
    return binary


def check_trace(events, paths):
    counts = Counter()
    opened = False
    for row in events:
        event, _, detail = row.partition("\t")
        if event == "require":
            if detail not in paths:
                raise ValueError(f"unexpected import {detail}")
        elif event == "case" and not opened:
            opened = True
        elif event == "passed" and opened:
            opened = False
        elif event == "check" and opened:
            pass
        elif event not in ("suite", "skip", "complete"):
            raise ValueError(f"unexpected event {row}")
        counts[event] += 1
    if (opened or not counts["passed"] or counts["complete"] != 1 or
            events[0] != "require\t" + paths[0] or events[-1] != f"complete\t{len(paths)}"):
        raise ValueError("incomplete Roact execution")
    return counts


def observe(vm, driver, paths, files):
    return run([vm, "--chunks", driver, *files], timeout=15).decode("utf-8").splitlines()


def swapped_capture_control(vm, compiler, folder, source, driver, library):
    # Recreate the suspected capture mix-up only inside the affected suite.
    text = source.read_bytes()
    site = b'describe("Host components", function()'
    if text.count(site) != 1:
        raise ValueError("missing Roact capture control site")
    mutant = folder / "swapped.luau"
    mutant.write_bytes(text.replace(site, site + b"\nlocal assign, createReconciler = createReconciler, assign"))
    binary = folder / "swapped.luaubc"
    binary.write_bytes(compile_source(compiler, mutant, 1, 1))
    trial = subprocess.run([vm, "--chunks", driver, binary, *library], capture_output=True, timeout=15)
    events = trial.stdout.splitlines()
    if (trial.returncode != 1 or b"attempt to call a nil value" not in trial.stderr
            or events.count(b"passed") != 5 or events[-2:] != [
                b"suite\tHost components", b"case\tshould invoke the renderer to mount host nodes"]):
        raise ValueError("swapped Roact bindings did not fail in the target case")


def check(args, folder, modules, specs):
    records, inputs, totals = {}, {}, Counter()
    loaded = set()
    drivers = {}
    original = {}
    for opt in range(3):
        pairs = {key: build_pair(args, folder / f"O{opt}-{i}", key, source, opt)
                 for i, (key, source) in enumerate({**modules, **specs}.items())}
        inputs[opt] = {key: pair[2] for key, pair in pairs.items()}
        for index, name in enumerate(specs):
            paths = [name, *modules]
            if opt == 0:
                driver_dir = folder / f"driver-{index}"
                driver_dir.mkdir()
                drivers[name] = build_driver(args.compiler, driver_dir, paths)
            driver = drivers[name]
            if name == "createReconciler.spec" and opt == 1:
                swapped_capture_control(args.vm, args.compiler, folder, specs[name], driver,
                                        [pairs[key][0] for key in modules])
            for test, library in ((0, 0), (1, 0), (0, 1), (1, 1)):
                files = [pairs[name][test], *(pairs[key][library] for key in modules)]
                context = f"{name} O{opt} spec={test} library={library}"
                try:
                    events = observe(args.vm, driver, paths, files)
                    counts = check_trace(events, paths)
                except (RuntimeError, ValueError) as error:
                    raise ValueError(f"{context} {error}") from error
                if name not in original:
                    original[name] = events
                    totals.update(counts)
                    loaded.update(row.split("\t")[1] for row in events if row.startswith("require\t"))
                    records[name] = dict(counts=dict(counts), trace_sha256=digest("\n".join(events).encode()))
                elif original[name] != events:
                    raise ValueError(f"{context} changed the original event sequence")
    trace = digest(json.dumps(original, sort_keys=True, separators=(",", ":")).encode())
    print("Roact", dict(totals), "loaded", len(loaded), "digest", trace)
    if loaded != set(modules) | set(specs):
        raise ValueError(f"unexercised Roact modules {sorted((set(modules) | set(specs)) - loaded)}")
    if trace != TRACE_SHA256:
        raise ValueError("original Roact events differ from the pinned trace")
    return dict(schema_version=1, compiler_commit=PIN, counts=dict(totals), specs=records,
                swapped_capture_control="rejected",
                roblox_only=sorted(ROBLOX_ONLY), vm_runs=len(records) * 12, trace_sha256=trace,
                modules=inputs, driver_sha256=sha256(DRIVER),
                tools={name: sha256(getattr(args, name)) for name in ("compiler", "vm", "lifter")})


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    for name in ("vendor", "compiler", "vm", "lifter", "report"):
        parser.add_argument("--" + name, type=Path, required=True)
    args = parser.parse_args()
    modules = sources(args.vendor, ROOT / "docs/source_corpus_v2.json", specs=False)
    specs = sources(args.vendor, ROOT / "docs/engine-v3/source-support.json", specs=True)
    with tempfile.TemporaryDirectory(prefix="roact-vm-") as folder:
        report = check(args, Path(folder), modules, specs)
    args.report.parent.mkdir(parents=True, exist_ok=True)
    args.report.write_text(json.dumps(report, indent=2) + "\n", encoding="utf-8", newline="\n")


if __name__ == "__main__":
    main()
