#!/usr/bin/env python3
"""Compare strict release builds in batch mode or on individual API requests.

Build the CLI and the existing benchmark_api example at both commits. Each
candidate has its own CLI output hashes, but every measured input must be
identical. Times exclude compilation, input reads, output writes and hashing.
Process CPU time, work set and cycles are separate whole-process observations.
"""
import argparse
import ctypes
import hashlib
import json
import math
import os
from pathlib import Path
import random
import statistics
import subprocess
import time

from benchmark_api import check_sources, decoded_size, write_json
from benchmark_v2 import peak_rss_reader
from roadmap_v2 import alone, sha256


def cpu_reader(process):
    if os.name != "nt":
        initial = os.times()
        def cpu():
            after = os.times()
            seconds = after.children_user + after.children_system - initial.children_user - initial.children_system
            return dict(cpu_seconds=seconds, cycles=None)
        return cpu
    kernel = ctypes.WinDLL("kernel32", use_last_error=True)
    handle = ctypes.c_void_p(int(process._handle))
    times = kernel.GetProcessTimes
    cycles = kernel.QueryProcessCycleTime
    times.argtypes = [ctypes.c_void_p] + [ctypes.POINTER(ctypes.c_ulonglong)] * 4
    cycles.argtypes = times.argtypes[:2]

    def cpu():
        stamps = [ctypes.c_ulonglong() for _ in range(4)]
        count = ctypes.c_ulonglong()
        valid = times(handle, *(ctypes.byref(value) for value in stamps))
        return dict(cpu_seconds=(stamps[2].value + stamps[3].value) / 1e7 if valid else None,
                    cycles=count.value if cycles(handle, ctypes.byref(count)) else None)
    return cpu


def measure(command, env, log, timeout):
    started = time.monotonic()
    peak = 0
    with log.open("xb") as stream:
        with subprocess.Popen(command, stdout=stream, stderr=stream, env=env) as proc:
            cpu = cpu_reader(proc)
            rss = peak_rss_reader(proc)
            while True:
                peak = max(peak, rss() or 0)
                left = timeout - (time.monotonic() - started)
                if left <= 0:
                    proc.kill()
                    raise TimeoutError(f"measurement timeout, see {log}")
                try:
                    code = proc.wait(timeout=min(left, .02))
                    break
                except subprocess.TimeoutExpired:
                    pass
            elapsed = time.monotonic() - started
            cost = cpu()
            peak = max(peak, rss() or 0)
    if code:
        raise RuntimeError(f"measurement exited {code}, see {log}")
    return cost | dict(peak_rss_bytes=peak or None, process_seconds=elapsed)


def paired(pairs, field):
    if any(pair[build][field] is None or pair[build][field] <= 0
           for pair in pairs for build in ("reference", "candidate")):
        return None
    stats = {build: statistics.median(p[build][field] for p in pairs)
             for build in ("reference", "candidate")}
    # One draw is one complete, order-alternated pair of processes.
    # Do not count the dependent warm calls as independent sessions.
    ratios = [p["reference"][field] / p["candidate"][field] for p in pairs]
    stats.update(ratios=ratios, paired_median_ratio=statistics.median(ratios))
    if len(pairs) >= 6:
        rng = random.Random(37)
        samples = sorted(statistics.median(rng.choices(ratios, k=len(ratios))) for _ in range(4000))
        stats["paired_bootstrap_95"] = [samples[99], samples[3899]]
    return stats


def verify_inventory(corpus, items, locked):
    # Both CLI and example expect a base64 .lua transport. An extension
    # left over from the source archive must never silently change the set.
    actual = {r["path"]: r["input_sha256"] for r in items}
    if any(path.is_file() and path.suffix.lower() in (".luau", ".luaubc") for path in corpus.rglob("*")):
        raise ValueError("unexpected .luau or .luaubc file in the encoded corpus")
    if not actual or len(actual) != len(items) or actual != locked:
        raise ValueError("corpus identity differs from the locked file set")


def file_measurements(rows, count, rounds, offset, expected_hash):
    """Recover the first and per-input median warm observations in manifest order."""
    if count < 1 or rounds < 1 or len(rows) != rounds + 1 or not 0 <= offset < count:
        raise ValueError("invalid per-file dimensions")
    for index, row in enumerate(rows):
        times = row["file_ns"]
        if (row["round"] != index or row["offset"] != (offset + index * count // len(rows)) % count
                or row["ordered_hashes_sha256"] != expected_hash or len(times) != count
                or any(type(ns) is not int or ns <= 0 for ns in times)
                or not math.isclose(row["seconds"], sum(times) / 1e9, rel_tol=1e-12)):
            raise ValueError("per-file measurement or output drift")
    warm = tuple(statistics.median(values) for values in zip(*(r["file_ns"] for r in rows[1:]), strict=True))
    return rows[0]["file_ns"], warm


def latency_quantiles(samples):
    """Nearest ranks over input files, computed inside each process."""
    result = {}
    for label, times in zip(("first", "warm"), samples, strict=True):
        ordered = sorted(times)
        for percentile in (50, 95, 99):
            rank = (percentile * len(ordered) + 99) // 100
            result[f"{label}_p{percentile}_seconds"] = ordered[rank - 1] / 1e9
    return result


def script_costs(items, sessions):
    # Descriptive per-input medians. Use the process pairs for intervals,
    # rather than treating scripts, repeats or percentiles as replicas.
    result = []
    for index, item in enumerate(items):
        cost = {"path": item["path"], "bytes": item["bytes"]}
        for pos, label in enumerate(("first_ns", "warm_ns")):
            a, b = ([pair[role][pos][index] for pair in sessions]
                    for role in ("reference", "candidate"))
            cost[label] = dict(reference=statistics.median(a), candidate=statistics.median(b),
                               paired_median_ratio=statistics.median(x / y for x, y in zip(a, b, strict=True)))
        result.append(cost)
    return result


def benchmark(args):
    if (not 1 <= args.rounds <= 50 or not 2 <= args.sessions <= 100
            or not 1 <= args.threads <= 64 or not math.isfinite(args.timeout) or args.timeout <= 0):
        raise ValueError("invalid benchmark budget")
    corpus = args.corpus.resolve(strict=True)
    work = args.keep.resolve()
    if not corpus.is_dir() or work.is_relative_to(corpus):
        raise ValueError("use a separate measurement directory")
    env = {k: v for k, v in os.environ.items()
           if not k.upper().startswith("MEDAL_") and k.upper() != "DEINLINE_ANCHOR_TRACE"}
    env["RUST_MIN_STACK"] = str(256 << 20)
    items = []
    for path in sorted(corpus.rglob("*.lua")):
        if not path.resolve().is_relative_to(corpus) or not path.is_file():
            raise ValueError("input escaped corpus")
        items.append(dict(path=path.relative_to(corpus).as_posix(), input_sha256=sha256(path),
                          bytes=decoded_size(path.read_bytes())))
    if not items or any(not row["bytes"] for row in items):
        raise ValueError("empty corpus or empty bytecode")
    inventory = args.inventory.read_bytes()
    verify_inventory(corpus, items, json.loads(inventory))
    work.mkdir(parents=True, exist_ok=False)
    tools, manifests, pairs, per_file = {}, {}, [], []
    mode = "try_decompile_bytecode_with_options" if args.per_file else "decompile_batch_with_options"
    for build in ("reference", "candidate"):
        cli, api = [p.resolve(strict=True) for p in getattr(args, build)]
        tools[build] = dict(cli=str(cli), api=str(api), cli_sha256=sha256(cli), api_sha256=sha256(api))
        destination = work / build
        measure([cli, "decompile-folder", corpus, destination, "--key", str(args.key),
                 "--threads", "1", "--strict-no-synthetic-control", *alone(cli)], env, work / f"{build}.log", args.timeout)
        scripts = [dict(path=r["path"], input_sha256=r["input_sha256"], groups=["all"],
                        source_sha256=sha256((destination / r["path"]).with_suffix(".luau"))) for r in items]
        manifest = work / f"{build}.json"
        write_json(manifest, dict(schema_version=1, decode_key=args.key, scripts=scripts))
        manifests[build] = dict(path=str(manifest), sha256=sha256(manifest), source=check_sources(destination, scripts))
        if args.per_file:
            hashes = "".join(script["source_sha256"] for script in scripts)
            manifests[build]["ordered_hashes_sha256"] = hashlib.sha256(hashes.encode("ascii")).hexdigest()
    for session in range(args.sessions):
        pair = {}
        file_pair = {}
        offset = session * len(items) // args.sessions
        for build in (list(tools) if session % 2 == 0 else list(tools)[::-1]):
            prefix = work / f"{session}-{build}"
            manifest = manifests[build]
            command = [tools[build]["api"], "--input-root", corpus, "--manifest", manifest["path"],
                       "--threads", str(args.threads), "--rounds", str(args.rounds),
                       "--report", prefix.with_suffix(".json")]
            if args.per_file:
                command.extend(["--per-file", "--offset", str(offset)])
            row = measure(command, env, prefix.with_suffix(".log"), args.timeout)
            api = json.loads(prefix.with_suffix(".json").read_bytes())
            if (api["api"] != mode or api["allocation_instrumented"] or api["manifest_sha256"] != manifest["sha256"]
                    or api["decode_key"] != args.key or api["scripts"] != len(items)
                    or api["executable_sha256"] != tools[build]["api_sha256"]
                    or len(api["rows"]) != args.rounds + 1 or api["option_bits"] != 8
                    or api["threads"] != args.threads or api["nonempty_scripts"] != len(items)
                    or (not args.per_file and any(r["output_tree_hash"] != manifest["source"] for r in api["rows"]))):
                raise ValueError(f"benchmark contract mismatch in {prefix}")
            if args.per_file:
                file_pair[build] = file_measurements(api["rows"], len(items), args.rounds, offset,
                                                     manifest["ordered_hashes_sha256"])
                row.update(latency_quantiles(file_pair[build]))
            first, *warm = [r["seconds"] for r in api["rows"]]
            pair[build] = row | dict(first_seconds=first, warm_seconds=statistics.median(warm))
        pairs.append(pair)
        if args.per_file:
            per_file.append(file_pair)
        print(session, {k: round(v["warm_seconds"] * 1000, 3) for k, v in pair.items()}, flush=True)
    if any(sha256(Path(value[t])) != value[t + "_sha256"] for value in tools.values() for t in ("cli", "api")):
        raise ValueError("tool changed while benchmarking")
    summary = {field: paired(pairs, field) for field in pairs[0]["candidate"]}
    if args.inventory.read_bytes() != inventory:
        raise ValueError("inventory changed while benchmarking")
    verify_inventory(corpus, [dict(path=f.relative_to(corpus).as_posix(), input_sha256=sha256(f))
                              for f in corpus.rglob("*.lua")], json.loads(inventory))
    report = dict(schema="tovek-batch-comparison/1", corpus=str(corpus), inputs=items, key=args.key,
                  inventory_sha256=sha256(args.inventory),
                  tools=tools, manifests=manifests, threads=args.threads, sessions=args.sessions,
                  rounds=args.rounds, pairs=pairs, summary=summary,
                  contract="Strict API calls on preloaded input. First and median subsequent calls timed separately. "
                           "Process CPU, cycles and peak RSS include startup and verification. "
                           "Every ratio divides the reference measurement by the candidate measurement.")
    if args.per_file:
        report.update(schema="tovek-file-comparison/1", files=script_costs(items, per_file),
                      contract="Sequential single-request API calls on preloaded bytes in a constructed pool. "
                               "File durations exclude source hash checks and caller disposal. "
                               "Sweep time sums API durations. The warm sweep statistic is the median of totals. "
                               "Latency quantiles use nearest ranks over files in each session, taking the median "
                               "of warm observations per file first. Whole-process CPU, cycles and peak RSS include "
                               "startup and verification. Each paired ratio divides reference by candidate.")
    write_json(work / "results.json", report)
    print(json.dumps(summary["warm_seconds"], indent=2))
    return report


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    for build in ("reference", "candidate"):
        parser.add_argument("--" + build, nargs=2, type=Path, required=True, metavar=("CLI", "BENCHMARK_API"))
    parser.add_argument("--corpus", type=Path, required=True, help="same folder of base64 .lua files for both builds")
    parser.add_argument("--inventory", type=Path, required=True, help="pinned JSON object of relative paths to encoded file SHA-256")
    parser.add_argument("--keep", type=Path, required=True, help="new local directory for reports and source trees")
    parser.add_argument("--key", type=int, choices=(1, 203), default=1)
    parser.add_argument("--sessions", type=int, default=8)
    parser.add_argument("--rounds", type=int, default=5)
    parser.add_argument("--threads", type=int, default=1)
    parser.add_argument("--per-file", action="store_true", help="measure individual API calls with rotating order")
    parser.add_argument("--timeout", type=float, default=300)
    benchmark(parser.parse_args())
