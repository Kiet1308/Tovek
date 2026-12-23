#!/usr/bin/env python3
"""DIX, the Decompiler Intelligence Index: one score for a Luau decompiler.

Like an index of language models, DIX averages independent evaluations, each
scored 0 to 100 on a frozen set of inputs, and keeps speed apart from it. Any
decompiler takes part through a command that reads Luau bytecode (raw, as
`luau-compile --binary` writes it) and writes source.

Evaluations, three pillars:

Correct (the output does what the bytecode did, run on the same VM):
  run     Luau's benchmark programs at -O0, -O1 and -O2 with line info. Library
          calls are recorded and compared, call by call (`check_bench_runtime`).
  strip   The same programs at -O2 without debug info (-g0).
  fuzz    Typed random programs (`fuzz_roundtrip`, fresh seeds), one profile
          each, the output compiled again at the level of its bytecode.
  emi     The benchmark programs changed by `emi_fuzz`: dead branches, one-pass
          loops, helpers Luau inlines back; what they print stays.
Robust:
  valid   Every input: output, without a crash or timeout, that compiles.
Readable (only output that compiles counts; anything else scores 0):
  struct  Structural likeness to the source (`source_fidelity`, style
          normalized), -O2 with line info.
  read    Readability against the source: generated names, length, nesting,
          artifacts (one-pass loops, empty arms, `== true`, `not not`).
  inline  Calls Luau inlined at -O2 (compiler labels) that the output calls
          again, as an F1 score against the calls the source makes.
  names   Local names of the source the output declares (line info has none).

A wrong output costs more than an ugly one: whoever reads it is misled. The
correct and robust evaluations score reliability, not the share that passed:
the chance that ten inputs in a row all come out right, `100 * p ** 10` for a
pass rate `p` (pass^k, as tau-bench scores agents). 98.3% passing is 84 points,
99.7% is 97, every one 100. The raw rates are kept beside the scores.

The index is the plain mean of the nine. `holdout` is the mean of `fuzz` and
`emi`, whose inputs are drawn fresh for the plan: every other set is one Tovek
was developed against.

    dix.py prepare --out RUN --bench DIR --vendor DIR --public TSV --compiler EXE --vm EXE --ast EXE --labeled EXE
    dix.py collect --out RUN --tool "Name=path/to/exe {input}" ...
    dix.py score   --out RUN
    dix.py board   --out RUN
"""
from __future__ import annotations

import argparse
import collections
import concurrent.futures
import csv
import hashlib
import html
import json
import math
import os
from pathlib import Path
import random
import re
import shlex
import threading
import statistics
import subprocess
import sys
import time

from check_bench_runtime import CALL_LIMIT, DRIVER, compare, compile_chunk, requirements
from emi_fuzz import decompile, mutants
from source_fidelity import canonicalize, compare_ast, parse_ast, tokens

SCHEMA = "dix-v1"
EVALS = (  # key, name, pillar, shown name
    ("run", "DIX-Run", "correct", "Chạy thật"),
    ("strip", "DIX-Strip", "correct", "Không debug"),
    ("fuzz", "DIX-Fuzz", "correct", "Fuzz"),
    ("emi", "DIX-EMI", "correct", "Biến thể EMI"),
    ("valid", "DIX-Valid", "robust", "Hợp lệ"),
    ("struct", "DIX-Struct", "readable", "Giống cấu trúc"),
    ("read", "DIX-Read", "readable", "Dễ đọc"),
    ("inline", "DIX-Inline", "readable", "Khôi phục inline"),
    ("names", "DIX-Names", "readable", "Tên biến"),
)
HOLDOUT = ("fuzz", "emi")
# Inputs in a row that must all come out right (pass^k).
RELIABILITY = 10
STRICT = ("run", "strip", "fuzz", "emi", "valid")
RUN_PROFILES = ((0, 1), (1, 1), (2, 1), (2, 0))
PUBLIC_PROFILES = ((0, 1), (1, 1), (2, 1), (2, 0))
FUZZ_PROFILES = tuple((o, g) for o in (0, 1, 2) for g in (0, 1, 2))
TOKEN_BUDGET = 16_000_000
# Counters a tool made up, by role (`v1`, `arg1`, `Argument1`) or by type
# (`num1`, `tbl1`, `Table1`).
GENERATED = re.compile(r"^(?:[vp]|(?:v|p|var|arg|args|l|u|r|reg|upval|upv|loc|local|tmp|unk|val|slot|t|a|f|fn|func|n|num|int|str|tbl|bool)_?\d+_?"
                       r"|(?:Value|Argument|Table|Index|Boolean|Number|Key|Condition|String|Function)\d+)$")

# A block comment, or (group 2) what may hold the same characters and is not one.
BLOCK_COMMENT = re.compile(r"""--\[(=*)\[.*?\]\1\]|(--[^\n]*|\[(=*)\[.*?\]\3\]"""
                           r"""|"(?:\\.|[^"\\])*"|'(?:\\.|[^'\\])*'|`(?:\\.|[^`\\])*`)""", re.S)


def digest(data: bytes) -> str:
    return hashlib.sha256(data).hexdigest()


def save(path: Path, value):
    path.parent.mkdir(parents=True, exist_ok=True)
    temporary = path.with_suffix(path.suffix + ".tmp")
    temporary.write_text(json.dumps(value, indent=1, ensure_ascii=False) + "\n", encoding="utf-8", newline="\n")
    temporary.replace(path)


def read(path: Path):
    return json.loads(path.read_text(encoding="utf-8"))


def stash(out: Path, raw: bytes) -> str:
    sha = digest(raw)
    path = out / "inputs" / (sha + ".luaubc")
    if not path.exists():
        path.parent.mkdir(parents=True, exist_ok=True)
        path.write_bytes(raw)
    return sha


def compile_raw(compiler, source, level, debug, vector=False, timeout=60):
    flags = ["--vector-lib=vector", "--vector-ctor=create"] if vector else []
    result = subprocess.run([str(compiler), "--binary", "--fflags=false", f"-O{level}", f"-g{debug}", *flags, str(source)],
                            capture_output=True, timeout=timeout)
    if result.returncode or not result.stdout or result.stdout[0] == 0:
        return None
    return result.stdout


# ---------------------------------------------------------------- source facts

def functions(tree):
    """{name: [body]} of every named function, and `<main>`: the chunk."""
    found = collections.defaultdict(list)
    found["<main>"].append(tree)

    def name(node):
        kind = node.get("type")
        if kind == "AstExprGlobal":
            return node["global"]
        if kind == "AstExprLocal":
            return node["local"]["name"]
        if kind == "AstExprIndexName":
            return node["index"]
        return None

    def visit(node):
        if isinstance(node, list):
            for item in node:
                visit(item)
            return
        if not isinstance(node, dict):
            return
        kind = node.get("type")
        if kind == "AstStatLocalFunction":
            found[node["name"]["name"]].append(node["func"]["body"])
        elif kind == "AstStatFunction" and name(node["name"]):
            found[name(node["name"])].append(node["func"]["body"])
        elif kind in ("AstStatLocal", "AstStatAssign"):
            for target, value in zip(node.get("vars", []), node.get("values", [])):
                label = target["name"] if kind == "AstStatLocal" else name(target)
                if label and isinstance(value, dict) and value.get("type") == "AstExprFunction":
                    found[label].append(value["body"])
        for value in node.values():
            visit(value)

    visit(tree)
    return found


def calls(body, helper):
    """Calls of `helper` in a function body, not in the functions inside it."""
    count = 0

    def visit(node):
        nonlocal count
        if isinstance(node, list):
            for item in node:
                visit(item)
            return
        if not isinstance(node, dict) or node.get("type") == "AstExprFunction":
            return
        if node.get("type") == "AstExprCall":
            callee = node["func"]
            kind = callee.get("type")
            label = (callee["local"]["name"] if kind == "AstExprLocal" else callee.get("global") if kind == "AstExprGlobal"
                     else callee.get("index") if kind == "AstExprIndexName" else None)
            count += label == helper
        for value in node.values():
            visit(value)

    visit(body)
    return count


def bindings(tree):
    """Names declared: locals, parameters, loop variables, local functions."""
    names = []

    def visit(node):
        if isinstance(node, list):
            for item in node:
                visit(item)
            return
        if not isinstance(node, dict):
            return
        kind = node.get("type")
        if kind == "AstStatLocal":
            names.extend(v["name"] for v in node.get("vars", []))
        elif kind == "AstStatLocalFunction":
            names.append(node["name"]["name"])
        elif kind == "AstExprFunction":
            names.extend(a["name"] for a in node.get("args", []))
        elif kind == "AstStatFor":
            names.append(node["var"]["name"])
        elif kind == "AstStatForIn":
            names.extend(v["name"] for v in node.get("vars", []))
        for value in node.values():
            visit(value)

    visit(tree)
    return [name for name in names if name != "_"]


def shape(tree, text):
    """What readability is judged by."""
    stats = collections.Counter()

    def constant(node, value):
        return isinstance(node, dict) and node.get("type") == "AstExprConstantBool" and node.get("value") is value

    def visit(node, depth):
        if isinstance(node, list):
            for item in node:
                visit(item, depth)
            return
        if not isinstance(node, dict):
            return
        kind = node.get("type", "")
        if kind == "AstStatBlock":
            stats["depth"] = max(stats["depth"], depth)
            body = node.get("body", [])
            for statement in body:
                if statement.get("type") == "AstStatBlock" and not any(
                        s.get("type") in ("AstStatLocal", "AstStatLocalFunction") for s in statement.get("body", [])):
                    stats["bare_do"] += 1
            stats["statements"] += len(body)
            for statement in body:
                visit(statement, depth + 1)
            return
        if kind == "AstStatWhile" and constant(node.get("condition"), True):
            body = node["body"].get("body", [])
            if body and body[-1].get("type") == "AstStatBreak":
                stats["one_pass"] += 1
        if kind == "AstStatRepeat" and constant(node.get("condition"), True):
            stats["one_pass"] += 1
        if kind == "AstStatIf":
            for arm in ("thenbody", "elsebody"):
                if isinstance(node.get(arm), dict) and node[arm].get("type") == "AstStatBlock" and not node[arm].get("body"):
                    stats["empty_arm"] += 1
        if kind == "AstExprBinary" and node.get("op") in ("CompareEq", "CompareNe") and (
                constant(node.get("left"), True) or constant(node.get("left"), False)
                or constant(node.get("right"), True) or constant(node.get("right"), False)):
            stats["bool_compare"] += 1
        if kind == "AstExprUnary" and node.get("op") == "Not" and isinstance(node.get("expr"), dict) and \
                node["expr"].get("type") == "AstExprUnary" and node["expr"].get("op") == "Not":
            stats["double_not"] += 1
        for value in node.values():
            visit(value, depth)

    visit(tree, 0)
    names = bindings(tree)
    stats["generated"] = sum(1 for n in names if GENERATED.match(n))
    stats["bindings"] = len(names)
    text = BLOCK_COMMENT.sub(lambda match: match.group(2) or "", text)
    lines = [line.strip() for line in text.splitlines()]
    # A string wrapped with `\z` is one line of code however long it is.
    stats["lines"] = sum(1 for before, line in zip([""] + lines, lines)
                         if line and not line.startswith("--") and not before.endswith("\\z"))
    return stats


def readability(out, src):
    """0..1: names, length, nesting and artifacts against the source."""
    share = lambda s: s["generated"] / s["bindings"] if s["bindings"] else 0
    names = 1 - max(0.0, share(out) - share(src))
    ratio = out["lines"] / max(1, src["lines"])
    length = min(1.0, 1 / ratio) if ratio > 0 else 0.0
    nesting = math.exp(-max(0, out["depth"] - src["depth"]) / 3)
    artifacts = sum(out[k] for k in ("one_pass", "empty_arm", "bool_compare", "double_not", "bare_do"))
    artifacts -= sum(src[k] for k in ("one_pass", "empty_arm", "bool_compare", "double_not", "bare_do"))
    clean = 1 / (1 + 10 * max(0, artifacts) / max(1, out["statements"]))
    return 0.35 * names + 0.25 * length + 0.2 * nesting + 0.2 * clean


# ---------------------------------------------------------------- prepare

def prepare(args):
    out = args.out
    if (out / "plan.json").exists():
        raise SystemExit("plan already frozen; use another --out")
    out.mkdir(parents=True, exist_ok=True)
    tools = {name: getattr(args, name) for name in ("compiler", "vm", "ast", "labeled")}
    cases, sources, pairs = [], {}, []
    work = out / "work"
    work.mkdir(exist_ok=True)

    def source_entry(key, path: Path):
        target = out / "sources" / (key + ".luau")
        target.parent.mkdir(parents=True, exist_ok=True)
        target.write_bytes(path.read_bytes())
        sources[key] = str(target.relative_to(out)).replace("\\", "/")
        return key

    # Benchmark programs: run, strip, emi.
    files = [p for p in sorted(args.bench.rglob("*")) if p.suffix in (".lua", ".luau") and p.name != "bench_support.lua"]
    drivers = {}

    def program_job(path):
        label = path.resolve().relative_to(args.bench.resolve()).with_suffix("").as_posix().replace("/", "__")
        needed = requirements(path, {})
        key = ", ".join(json.dumps(name) for name in needed)
        rows, emi_rows = [], []
        chunks = {}
        for level, debug in RUN_PROFILES:
            raw = compile_raw(args.compiler, path, level, debug)
            modules = [compile_raw(args.compiler, m, level, debug) for m in needed.values()]
            if raw is None or any(m is None for m in modules):
                continue
            chunk = stash(out, raw)
            module_shas = [stash(out, m) for m in modules]
            before = [out / "inputs" / (s + ".luaubc") for s in (chunk, *module_shas)]
            status, _, _ = compare(args.vm, drivers[key], before, before)
            if status != "pass":  # the program itself does not repeat
                continue
            chunks[(level, debug)] = (chunk, module_shas)
            rows.append(dict(id=f"run-{label}-O{level}g{debug}", suite="strip" if debug == 0 else "run", program=label,
                             opt=level, debug=debug, input=chunk, modules=module_shas, drivers=key,
                             source=label if (level, debug) == (2, 1) else None))
        rng = random.Random(f"{args.seed}:{label}")
        for variant in range(args.emi_variants):
            level, debug = ((2, 1), (2, 0))[variant % 2]
            if (level, debug) not in chunks:
                continue
            steps = mutants(path.read_bytes(), args.ast, rng, rng.randint(2, args.emi_operators))
            if not steps:
                continue
            mutant = work / f"{label}-emi{variant}.luau"
            mutant.write_bytes(steps[-1][0])
            raw = compile_raw(args.compiler, mutant, level, debug)
            if raw is None:
                continue
            chunk = stash(out, raw)
            original, module_shas = chunks[(level, debug)]
            before = [out / "inputs" / (s + ".luaubc") for s in (original, *module_shas)]
            after = [out / "inputs" / (s + ".luaubc") for s in (chunk, *module_shas)]
            status, _, _ = compare(args.vm, drivers[key], before, after)
            if status != "pass":  # a mutant that prints otherwise is dropped
                continue
            emi_rows.append(dict(id=f"emi-{label}-{variant}", suite="emi", program=label, opt=level, debug=debug,
                                 input=chunk, fixed_modules=module_shas, drivers=key,
                                 operators=[d for _, d in steps]))
        return label, path, rows + emi_rows

    for path in files:
        needed = requirements(path, {})
        key = ", ".join(json.dumps(name) for name in needed)
        if key not in drivers:
            drivers[key] = []
            for trace in ("true", "false"):
                source = out / "drivers" / f"driver{len(drivers)}-{trace}.luau"
                source.parent.mkdir(parents=True, exist_ok=True)
                source.write_text(DRIVER.replace("LIMIT", str(CALL_LIMIT)).replace("MODULES", key).replace("TRACE", trace),
                                  encoding="utf-8", newline="\n")
                if error := compile_chunk(args.compiler, source, source.with_suffix(".luaubc"), 1):
                    raise SystemExit(error)
                drivers[key].append(str(source.with_suffix(".luaubc").relative_to(out)).replace("\\", "/"))
    driver_paths = {key: [out / p for p in value] for key, value in drivers.items()}
    plan_drivers = drivers
    drivers = driver_paths
    with concurrent.futures.ThreadPoolExecutor(args.workers) as pool:
        for label, path, rows in pool.map(program_job, files):
            if any(r["source"] for r in rows if r["suite"] == "run"):
                source_entry(label, path)
            cases.extend(rows)
    print(f"programs: {collections.Counter(c['suite'] for c in cases)}", flush=True)

    # Typed random programs.
    from fuzz_roundtrip import DRIVER as FUZZ_DRIVER, comparable, generate, source_of
    fuzz_driver = out / "drivers" / "fuzz.luau"
    fuzz_driver.write_text(FUZZ_DRIVER, encoding="utf-8", newline="\n")
    driver_raw = compile_raw(args.compiler, fuzz_driver, 1, 1, vector=True)
    fuzz_driver.with_suffix(".luaubc").write_bytes(driver_raw)

    def fuzz_job(seed):
        rng = random.Random(seed)
        units, families = generate(seed)
        source = work / f"fuzz{seed}.luau"
        source.write_text(source_of(units), encoding="utf-8", newline="\n")
        level, debug = rng.choice(FUZZ_PROFILES)
        raw = compile_raw(args.compiler, source, level, debug, vector=True)
        if raw is None:
            return None
        chunk = stash(out, raw)
        result = subprocess.run([str(args.vm), str(out / "inputs" / (chunk + ".luaubc")), str(fuzz_driver.with_suffix(".luaubc"))],
                                capture_output=True, timeout=30)
        text = result.stdout.decode("utf-8", "replace").replace("\r\n", "\n")
        if result.returncode != 0 or "not enough memory" in text:
            return None
        return dict(id=f"fuzz-{seed}", suite="fuzz", opt=level, debug=debug, input=chunk, families=families,
                    reference=comparable(text))

    seeds = range(args.fuzz_start, args.fuzz_start + args.fuzz_seeds)
    with concurrent.futures.ThreadPoolExecutor(args.workers) as pool:
        cases.extend(case for case in pool.map(fuzz_job, seeds) if case)
    print(f"fuzz: {sum(c['suite'] == 'fuzz' for c in cases)}", flush=True)

    # Public modules: valid, and the readable pillar at -O2 -g1.
    public = []
    for line in args.public.read_text(encoding="utf-8").splitlines():
        cells = line.split("\t")
        if cells and cells[0] == "public-O2":
            path = args.vendor / cells[5]
            if path.exists():
                public.append(path)
    for path in sorted(set(public)):
        label = "public__" + path.resolve().relative_to(args.vendor.resolve()).with_suffix("").as_posix().replace("/", "__")
        for level, debug in PUBLIC_PROFILES:
            raw = compile_raw(args.compiler, path, level, debug)
            if raw is None:
                continue
            cases.append(dict(id=f"public-{label}-O{level}g{debug}", suite="public", program=label, opt=level,
                              debug=debug, input=stash(out, raw), source=label if (level, debug) == (2, 1) else None))
        source_entry(label, path)
    print(f"public: {sum(c['suite'] == 'public' for c in cases)}", flush=True)

    # Calls Luau inlined, from compiler labels, at -O2 -g1.
    from bytecode_roundtrip import parse_chunk
    from inline_oracle import compile_labeled

    def inline_job(case):
        path = out / sources[case["source"]]
        try:
            raw, events = compile_labeled(args.compiler, args.labeled, path, 2, 1)
        except (ValueError, subprocess.SubprocessError, OSError):
            return []
        chunk = parse_chunk(raw, 1)
        names = ["<main>" if index == chunk.main else (chunk.strings[p.name - 1].decode(errors="replace") if p.name else None)
                 for index, p in enumerate(chunk.protos)]
        seen = collections.Counter((e["owner"], e["helper"]) for e in events if e["depth"] == 0)
        tree = parse_ast(args.ast, path)
        owners = functions(tree)
        rows = []
        for (owner, helper), copies in sorted(seen.items()):
            owner_name, helper_name = names[owner], names[helper]
            if not owner_name or not helper_name:
                continue
            source_calls = sum(calls(body, helper_name) for body in owners.get(owner_name, []))
            if source_calls:
                rows.append(dict(case=case["id"], owner=owner_name, helper=helper_name, copies=copies, source_calls=source_calls))
        return rows

    readable = [c for c in cases if c.get("source")]
    with concurrent.futures.ThreadPoolExecutor(args.workers) as pool:
        for rows in pool.map(inline_job, readable):
            pairs.extend(rows)
    print(f"inline pairs: {len(pairs)}", flush=True)

    plan = dict(schema=SCHEMA, created_utc=time.strftime("%Y-%m-%dT%H:%M:%SZ", time.gmtime()), seed=args.seed,
                tools={k: dict(path=str(v), sha256=digest(Path(v).read_bytes())) for k, v in tools.items()},
                drivers=plan_drivers, fuzz_driver=str(fuzz_driver.with_suffix(".luaubc").relative_to(out)).replace("\\", "/"),
                sources=sources, cases=cases, inline_pairs=pairs,
                contract="Frozen before any decompiler runs. Raw Luau bytecode v9 (key 1). Every output is compiled "
                         "again unchanged at the level of its input. Benchmark programs and public modules were seen in "
                         "Tovek's development; fuzz seeds and EMI mutants are drawn for this plan.")
    save(out / "plan.json", plan)
    print(json.dumps(dict(cases=len(cases), suites=collections.Counter(c["suite"] for c in cases),
                          inputs=len({c["input"] for c in cases}), inline_pairs=len(pairs))), flush=True)


# ---------------------------------------------------------------- collect

def slug(label):
    return re.sub(r"[^a-z0-9]+", "-", label.lower()).strip("-")


def collect(args):
    plan = read(args.out / "plan.json")
    inputs = sorted({c["input"] for c in plan["cases"]} | {m for c in plan["cases"] for m in c.get("modules", [])})
    for spec in args.tool:
        label, _, command = spec.partition("=")
        if not command:
            raise SystemExit("--tool takes Name=command")
        folder = args.out / "tools" / slug(label)
        folder.mkdir(parents=True, exist_ok=True)
        tool = shlex.split(command, posix=False)
        remote = tool[0] in ("http-raw", "http-json")
        exe = Path(tool[0])
        identity = dict(label=label, command=tool, kind="api" if remote else "cli",
                        sha256=digest(exe.read_bytes()) if not remote and exe.exists() else None)
        if (folder / "identity.json").exists() and read(folder / "identity.json")["sha256"] != identity["sha256"]:
            raise SystemExit(f"{label}: another executable collected into this folder")
        save(folder / "identity.json", identity)
        service = Service(tool, args.rpm) if remote else None

        def job(sha):
            receipt = folder / (sha + ".json")
            if receipt.exists():
                return read(receipt)
            chunk, output = args.out / "inputs" / (sha + ".luaubc"), folder / (sha + ".luau")
            if service:
                row = service.decompile(chunk, output, args.timeout)
            else:
                status, seconds = decompile(tool, chunk, output, args.timeout)
                row = dict(status=status, seconds=seconds)
            save(receipt, row)
            return row

        start = time.perf_counter()
        with concurrent.futures.ThreadPoolExecutor(4 if remote else args.workers) as pool:
            rows = list(pool.map(job, inputs))
        print(f"{label}: {len(rows)} inputs in {time.perf_counter() - start:.0f}s "
              f"{dict(collections.Counter(r['status'] for r in rows))}", flush=True)


class Service:
    """A decompiler behind HTTP: `http-raw URL` posts the bytes, `http-json URL`
    posts `{"script": base64}`. More words say what differs: `field=value` for
    the JSON body, where `{base64}` is the bytecode, `key=NAME` for a Bearer key
    in that environment variable, and `source=a.b` for where a JSON answer holds
    the source. Requests keep to `rpm` a minute across threads, and a busy
    answer (429, 5xx) is tried again after the wait it asks for."""

    def __init__(self, tool, rpm):
        self.kind, self.url, *words = tool
        self.interval = 60 / rpm
        self.fields = dict(word.split("=", 1) for word in words)
        key = self.fields.pop("key", None)
        self.headers = {"Authorization": "Bearer " + os.environ[key]} if key else {}
        self.source = self.fields.pop("source", None)
        self.fields = self.fields or {"script": "{base64}"}
        self.lock, self.next = threading.Lock(), 0.0

    def slot(self):
        with self.lock:
            now = time.monotonic()
            wait = max(0.0, self.next - now)
            self.next = max(now, self.next) + self.interval
        time.sleep(wait)

    def decompile(self, chunk, output, timeout):
        import base64
        import urllib.error
        import urllib.request
        data = chunk.read_bytes()
        if self.kind == "http-raw":
            body, kind = data, "application/octet-stream"
        else:
            text = base64.b64encode(data).decode("ascii")
            body = json.dumps({name: value.replace("{base64}", text) for name, value in self.fields.items()}).encode()
            kind = "application/json"
        attempts = []
        for attempt in range(5):
            self.slot()
            request = urllib.request.Request(self.url, data=body, method="POST", headers={
                "Content-Type": kind, "User-Agent": "decompiler-benchmark/1.0", **self.headers})
            start = time.perf_counter()
            retry_after = None
            try:
                with urllib.request.urlopen(request, timeout=timeout) as response:
                    code, text = response.status, response.read()
            except urllib.error.HTTPError as error:
                code, text = error.code, error.read()
                retry_after = error.headers.get("Retry-After")
            except (OSError, TimeoutError) as error:
                code, text = None, str(error).encode()
            seconds = time.perf_counter() - start
            attempts.append(dict(code=code, seconds=seconds))
            if code in (429, 500, 502, 503, 504) or code is None:
                try:
                    delay = float(retry_after) if retry_after else 2 ** (attempt + 1)
                except ValueError:
                    delay = 10.0
                time.sleep(min(120.0, delay))
                continue
            break
        if code == 200 and self.source:
            try:
                answer = json.loads(text)
            except ValueError:
                answer = None
            for name in self.source.split("."):
                answer = answer.get(name) if isinstance(answer, dict) else None
            code, text = (200, answer.encode()) if isinstance(answer, str) else (422, text)
        if code == 200:
            output.write_bytes(text)
            status = "output" if text.strip() else "empty"
        else:
            output.with_suffix(".error").write_bytes(text[:20000])
            status = "timeout" if code is None else "error"
        return dict(status=status, seconds=seconds, http=code, attempts=attempts)


# ---------------------------------------------------------------- score

def score(args):
    plan = read(args.out / "plan.json")
    out = args.out
    vm, compiler, ast = (Path(plan["tools"][k]["path"]) for k in ("vm", "compiler", "ast"))
    drivers = {key: [out / p for p in value] for key, value in plan["drivers"].items()}
    fuzz_driver = out / plan["fuzz_driver"]
    source_trees, source_shapes, source_tokens = {}, {}, {}
    for key, path in plan["sources"].items():
        tree = parse_ast(ast, out / path)
        source_trees[key] = tree
        source_shapes[key] = shape(tree, (out / path).read_text(encoding="utf-8", errors="replace"))
        source_tokens[key] = len(tokens(canonicalize(tree)[0]))
    from fuzz_roundtrip import comparable
    results = {}
    for folder in sorted((out / "tools").iterdir()):
        identity = read(folder / "identity.json")
        receipts = {p.stem: read(p) for p in folder.glob("*.json") if p.name != "identity.json" and len(p.stem) == 64}
        rebuilt_dir = folder / "rebuilt"
        rebuilt_dir.mkdir(exist_ok=True)

        def rebuilt(sha, level, debug, vector=False):
            """The output compiled again at the level of its input, or None. `-g2`
            keeps locals that `-g1` folds: a closure is new or shared by that."""
            if receipts.get(sha, {}).get("status") != "output":
                return None
            target = rebuilt_dir / f"{sha}-O{level}g{debug}{'v' if vector else ''}.luaubc"
            if target.exists():
                return target if target.stat().st_size else None
            raw = compile_raw(compiler, folder / (sha + ".luau"), level, debug, vector=vector)
            # Two cases can share an input: the file appears whole or not at all.
            temporary = target.with_name(f"{target.name}.{os.getpid()}.{threading.get_ident()}.tmp")
            temporary.write_bytes(raw or b"")
            try:
                os.replace(temporary, target)
            except PermissionError:
                # Windows: the other case wrote the same bytes and has them open.
                if not target.exists():
                    raise
                temporary.unlink()
            return target if raw else None

        def run_case(case):
            if case["suite"] in ("run", "strip"):
                chunks = [rebuilt(s, case["opt"], case["debug"]) for s in (case["input"], *case["modules"])]
                if any(c is None for c in chunks):
                    return False
                before = [out / "inputs" / (s + ".luaubc") for s in (case["input"], *case["modules"])]
                return compare(vm, drivers[case["drivers"]], before, chunks)[0] == "pass"
            if case["suite"] == "emi":
                chunk = rebuilt(case["input"], case["opt"], case["debug"])
                if chunk is None:
                    return False
                modules = [out / "inputs" / (s + ".luaubc") for s in case["fixed_modules"]]
                before = [out / "inputs" / (case["input"] + ".luaubc"), *modules]
                return compare(vm, drivers[case["drivers"]], before, [chunk, *modules])[0] == "pass"
            if case["suite"] == "fuzz":
                chunk = rebuilt(case["input"], case["opt"], case["debug"], vector=True)
                if chunk is None:
                    return False
                try:
                    result = subprocess.run([str(vm), str(chunk), str(fuzz_driver)], capture_output=True, timeout=30)
                except subprocess.TimeoutExpired:
                    return False
                text = comparable(result.stdout.decode("utf-8", "replace").replace("\r\n", "\n"))
                return result.returncode == 0 and text == case["reference"]
            return None

        def valid_case(case):
            return rebuilt(case["input"], case["opt"], case["debug"], vector=case["suite"] == "fuzz") is not None

        def readable_case(case):
            key = case["source"]
            sha = case["input"]
            if rebuilt(sha, case["opt"], case["debug"]) is None:
                return key, None
            output = folder / (sha + ".luau")
            try:
                tree = parse_ast(ast, output)
            except (ValueError, subprocess.SubprocessError, OSError):
                return key, None
            text = output.read_text(encoding="utf-8", errors="replace")
            fidelity = compare_ast(source_trees[key], tree, token_pair_budget=TOKEN_BUDGET)
            struct = fidelity.get("style_normalized_ratio", 0.0) if fidelity.get("status") == "measured" else 0.0
            facts = shape(tree, text)
            return key, dict(struct=struct, read=readability(facts, source_shapes[key]),
                             names=collections.Counter(bindings(tree)), owners=functions(tree))

        cases = plan["cases"]
        with concurrent.futures.ThreadPoolExecutor(args.workers) as pool:
            passed = dict(zip([c["id"] for c in cases], pool.map(run_case, cases)))
            valid = list(pool.map(valid_case, cases))
            readable = dict(pool.map(readable_case, [c for c in cases if c.get("source")]))
        # A busy machine can push a run past its time limit: each failure runs once more alone.
        for case in cases:
            if passed[case["id"]] is False:
                passed[case["id"]] = run_case(case)

        def rate(suite):
            rows = [c for c in cases if c["suite"] == suite]
            by_program = collections.defaultdict(list)
            for c in rows:
                by_program[c.get("program", c["id"])].append(passed[c["id"]])
            return 100 * statistics.mean(statistics.mean(v) for v in by_program.values()) if by_program else None

        raw = dict(run=rate("run"), strip=rate("strip"), fuzz=rate("fuzz"), emi=rate("emi"),
                   valid=100 * sum(valid) / len(valid))
        evals = {key: None if value is None else 100 * (value / 100) ** RELIABILITY for key, value in raw.items()}
        measured = [r for key, r in readable.items() if source_tokens[key] ** 2 <= TOKEN_BUDGET]
        evals["struct"] = 100 * statistics.mean(r["struct"] if r else 0 for r in measured) if measured else None
        evals["read"] = 100 * statistics.mean(r["read"] if r else 0 for r in readable.values())
        matched = total = 0
        for key, result in readable.items():
            source_names = collections.Counter(bindings(source_trees[key]))
            total += sum(source_names.values())
            if result:
                matched += sum(min(count, result["names"][name]) for name, count in source_names.items())
        evals["names"] = 100 * matched / total if total else None
        hit = got = want = 0
        by_case = {c["id"]: c for c in cases}
        for pair in plan["inline_pairs"]:
            result = readable.get(by_case[pair["case"]]["source"])
            found = sum(calls(body, pair["helper"]) for body in result["owners"].get(pair["owner"], [])) if result else 0
            hit += min(found, pair["source_calls"])
            got += found
            want += pair["source_calls"]
        precision, recall = (hit / got if got else 0), (hit / want if want else 0)
        # A test set with no labelled inline pairs (another compiler) cannot judge inlining.
        evals["inline"] = None if not plan["inline_pairs"] else \
            100 * (2 * precision * recall / (precision + recall)) if precision + recall else 0.0
        present = [v for v in evals.values() if v is not None]
        seconds = [r["seconds"] for r in receipts.values() if r["status"] == "output"]
        statuses = collections.Counter(r["status"] for r in receipts.values())
        results[identity["label"]] = dict(
            label=identity["label"], kind=identity.get("kind", "cli"), evals=evals, pass_rates=raw,
            index=statistics.mean(present),
            holdout=statistics.mean(evals[k] for k in HOLDOUT if evals[k] is not None),
            pillars={p: statistics.mean(evals[k] for k, _, pillar, _ in EVALS if pillar == p and evals[k] is not None)
                     for p in ("correct", "robust", "readable")},
            speed=dict(median_ms=1000 * statistics.median(seconds) if seconds else None,
                       p90_ms=1000 * sorted(seconds)[int(0.9 * (len(seconds) - 1))] if seconds else None,
                       total_s=sum(r["seconds"] for r in receipts.values())),
            statuses=dict(statuses),
            failures={suite: [c["id"] for c in cases if c["suite"] == suite and passed[c["id"]] is False][:40]
                      for suite in ("run", "strip", "fuzz", "emi")},
            inline=dict(precision=precision, recall=recall, pairs=len(plan["inline_pairs"])))
        print(f"{identity['label']}: index {results[identity['label']]['index']:.1f} "
              + " ".join(f"{k}={v:.1f}" for k, v in evals.items() if v is not None), flush=True)
    counts = collections.Counter(c["suite"] for c in plan["cases"])
    save(out / "scores.json", dict(schema=SCHEMA, scored_utc=time.strftime("%Y-%m-%dT%H:%M:%SZ", time.gmtime()),
                                   evals=[dict(key=k, name=n, pillar=p, title=t) for k, n, p, t in EVALS],
                                   holdout=HOLDOUT, reliability=RELIABILITY, strict=STRICT, cases=dict(counts), inline_pairs=len(plan["inline_pairs"]),
                                   readable_files=sum(1 for c in plan["cases"] if c.get("source")),
                                   results=results))


# ---------------------------------------------------------------- board

def board(args):
    scores = read(args.out / "scores.json")
    rows = sorted(scores["results"].values(), key=lambda r: -r["index"])
    print(f"{'#':>2} {'Decompiler':24} {'Index':>6} {'Holdout':>8} " + " ".join(f"{e['key']:>7}" for e in scores["evals"])
          + f" {'ms/file':>8}")
    for rank, row in enumerate(rows, 1):
        cells = " ".join(f"{row['evals'][e['key']]:7.1f}" if row["evals"][e["key"]] is not None else "      -"
                         for e in scores["evals"])
        print(f"{rank:2} {row['label']:24} {row['index']:6.1f} {row['holdout']:8.1f} {cells} {row['speed']['median_ms'] or 0:8.1f}")
    target = args.html or (args.out / "board.html")
    target.write_text(render(scores, rows), encoding="utf-8", newline="\n")
    print(f"board: {target}")
    table = target.with_name("dix-scores.csv")
    with table.open("w", encoding="utf-8", newline="") as file:
        writer = csv.writer(file, lineterminator="\n")
        writer.writerow(["decompiler", "family", "kind", "index", "holdout", "correct", "robust", "readable",
                         *(e["key"] for e in scores["evals"]), *(f"pass_{k}" for k in STRICT),
                         "inline_precision", "inline_recall", "median_ms"])
        tenth = lambda x: "" if x is None else f"{x:.1f}"
        for row in rows:
            writer.writerow([row["label"], "Tovek" if row["label"].startswith("Tovek") else "Khác", row["kind"].upper(),
                             tenth(row["index"]), tenth(row["holdout"]),
                             *(tenth(row["pillars"][k]) for k in ("correct", "robust", "readable")),
                             *(tenth(row["evals"][e["key"]]) for e in scores["evals"]),
                             *(f"{row['pass_rates'][k]:.2f}" for k in STRICT),
                             tenth(100 * row["inline"]["precision"]), tenth(100 * row["inline"]["recall"]),
                             tenth(row["speed"]["median_ms"] or 0)])
    print(f"table: {table}")


def render(scores, rows):
    """A standalone page: the ranking, each evaluation, and speed."""
    data = json.dumps(dict(evals=scores["evals"], rows=rows, cases=scores["cases"], pairs=scores["inline_pairs"],
                           files=scores["readable_files"], when=scores["scored_utc"]), ensure_ascii=False)
    return BOARD.replace("__DATA__", html.escape(data, quote=False).replace("&amp;", "&"))


BOARD = r"""<!DOCTYPE html>
<html lang="vi"><head><meta charset="utf-8"><title>DIX — Decompiler Intelligence Index</title>
<meta name="viewport" content="width=device-width, initial-scale=1">
<style>
body{font:15px/1.5 system-ui,sans-serif;margin:0;background:#fafaf8;color:#1d1d1b}
main{max-width:1100px;margin:0 auto;padding:32px 20px}
h1{font-size:26px;margin:0 0 4px}p.lede{color:#555;margin:0 0 24px}
.bar{display:flex;align-items:center;gap:12px;margin:6px 0}.bar span.n{width:190px;text-align:right}
.bar div.t{flex:1;background:#ecebe6;border-radius:4px;height:26px;position:relative}
.bar div.f{height:100%;border-radius:4px;background:#3b6ea8}.bar b{width:52px}
table{border-collapse:collapse;width:100%;margin:24px 0;font-variant-numeric:tabular-nums}
th,td{padding:6px 8px;border-bottom:1px solid #e3e2dc;text-align:right}th:first-child,td:first-child{text-align:left}
th{font-weight:600;font-size:13px;color:#444}.pill{font-size:12px;color:#777}
small{color:#777}
</style></head><body><main>
<h1>DIX — Decompiler Intelligence Index</h1>
<p class="lede">Trung bình của 9 bài đánh giá, mỗi bài 0–100. <span id="when"></span></p>
<div id="bars"></div>
<table id="table"></table>
<p><small id="foot"></small></p>
</main>
<script id="data" type="application/json">__DATA__</script>
<script>
const d = JSON.parse(document.getElementById('data').textContent);
document.getElementById('when').textContent = 'Chấm lúc ' + d.when + '.';
const bars = document.getElementById('bars');
for (const r of d.rows) {
  const e = document.createElement('div'); e.className = 'bar';
  e.innerHTML = `<span class="n"></span><div class="t"><div class="f"></div></div><b></b>`;
  e.querySelector('.n').textContent = r.label;
  e.querySelector('.f').style.width = r.index + '%';
  e.querySelector('b').textContent = r.index.toFixed(1);
  bars.appendChild(e);
}
const t = document.getElementById('table');
const head = ['Decompiler', 'Index', 'Holdout', ...d.evals.map(e => e.title), 'ms/tệp'];
t.innerHTML = '<tr>' + head.map(h => `<th>${h}</th>`).join('') + '</tr>';
for (const r of d.rows) {
  const cells = [r.label, r.index.toFixed(1), r.holdout.toFixed(1),
    ...d.evals.map(e => r.evals[e.key] == null ? '–' : r.evals[e.key].toFixed(1)),
    r.speed.median_ms == null ? '–' : r.speed.median_ms.toFixed(1)];
  const row = document.createElement('tr');
  for (const c of cells) { const td = document.createElement('td'); td.textContent = c; row.appendChild(td); }
  t.appendChild(row);
}
document.getElementById('foot').textContent = 'Bộ thử: ' + Object.entries(d.cases).map(([k, v]) => `${k} ${v}`).join(', ')
  + `; ${d.files} tệp chấm độ đẹp; ${d.pairs} cặp hàm bị inline.`;
</script></body></html>
"""


def main():
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument("stage", choices=("prepare", "collect", "score", "board"))
    parser.add_argument("--out", type=Path, required=True)
    for name in ("bench", "vendor", "public", "compiler", "vm", "ast", "labeled"):
        parser.add_argument(f"--{name}", type=Path)
    parser.add_argument("--seed", type=int, default=20261218)
    parser.add_argument("--fuzz-start", type=int, default=3_000_000_000)
    parser.add_argument("--fuzz-seeds", type=int, default=300)
    parser.add_argument("--emi-variants", type=int, default=2)
    parser.add_argument("--emi-operators", type=int, default=8)
    parser.add_argument("--tool", action="append", default=[], metavar='"Name=command {input}"')
    parser.add_argument("--timeout", type=float, default=60)
    parser.add_argument("--rpm", type=float, default=55, help="requests a minute to an `http-*` decompiler")
    parser.add_argument("--workers", type=int, default=max(1, (os.cpu_count() or 2) // 2))
    parser.add_argument("--html", type=Path)
    args = parser.parse_args()
    args.out = args.out.resolve()
    args.version = {}
    if args.stage == "prepare":
        for name in ("bench", "vendor", "public", "compiler", "vm", "ast", "labeled"):
            if getattr(args, name) is None:
                parser.error(f"--{name} is required for prepare")
            setattr(args, name, getattr(args, name).resolve(strict=True))
    globals()[args.stage](args)


if __name__ == "__main__":
    main()
