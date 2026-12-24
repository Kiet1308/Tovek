#!/usr/bin/env python3
"""DIX, the Decompiler Intelligence Index: one score for a Luau decompiler.

Any decompiler takes part through a command that reads Luau bytecode (raw, as
`luau-compile --binary` writes it) and writes source, or through a web service.
docs/dix.md has the rules; this is what the numbers are:

Correct, half of the index. Two halves of equal weight, real programs (Luau's
benchmark programs) and generated ones (`fuzz_roundtrip`). A file of a real
program is one item, judged in every program it is part of while the other
files stay as Luau compiled them: it is right when every level and every variant
`emi_fuzz` makes of it does on the test VM what its bytecode did. Every factor
of ten of right items for each failure is worth 25 points:

    25 * log10((items + 1) / (failed + 1)), at most 100

Struct, a quarter. How alike the output and the source are in structure
(`source_fidelity.likeness`): names, layout and style are left aside.
Names, a quarter. Every variable of the output is paired with the source
variable used in the same places: F1 of the pairs with the same name.
Both are means over open source modules, drawn from public repositories after
the tools were frozen. Nobody can run a module, so both are multiplied by the
share of real programs the tool gets right.

Beside the index, not in it: the index without generated programs, Struct and
Names on the benchmark programs, calls Luau inlined that the output makes again,
time, and what went wrong (another behavior, no Luau, no output, a service
that did not take the file).

    dix.py freeze  --out RUN --seed-from "where the seed will come from" --compiler EXE --vm EXE --ast EXE [--labeled EXE]
                   --tool "Name=path/to/exe {input}" ...
    dix.py prepare --out RUN --seed N --bench DIR
    dix.py collect --out RUN --tool "Name=path/to/exe {input}" ...
    dix.py score   --out RUN [--junk Name]
    dix.py board   --out RUN

`prepare` ends with `check`: an input stays only when its own source agrees
with itself at all nine -O/-g levels and with its lines moved. For a plan
frozen before that rule `check` runs alone and leaves plan.json as it is.

`score --index 1.1` and `board --index 1.1` give such an old plan its first
index, the mean of nine evaluations (EVALS). `run`, `strip`, `fuzz`, `emi` and
`valid` score the chance that ten inputs in a row all come out right,
`100 * p ** 10` for a pass rate `p`; `struct`, `read`, `inline` and `names`
compare with the source, and output that does not compile gets 0 there.
"""
from __future__ import annotations

import argparse
import base64
import collections
import concurrent.futures
import contextlib
import csv
import datetime
import difflib
import hashlib
import html
import io
import json
import math
import os
from pathlib import Path
import random
import re
import secrets
import shlex
import shutil
import statistics
import subprocess
import sys
import tarfile
import tempfile
import threading
import time
import urllib.error
import urllib.request

from check_bench_runtime import CALL_LIMIT, DRIVER, compare, observe, requirements
from emi_fuzz import decompile, line_starts, mutants, span
from fuzz_roundtrip import DRIVER as FUZZ_DRIVER, comparable, generate, source_of
from source_fidelity import canonicalize, common_subsequence, likeness, parse_ast, tokens

SCHEMA = "dix-v2"
LEVELS = tuple((o, g) for o in (0, 1, 2) for g in (0, 1, 2))
PROFILES = ((0, 1), (1, 1), (2, 1), (2, 0))  # of real programs
SIZES = (1, 2, 4, 8, 16)  # of generated programs, one after the other
# What became of a program, the worst first.
OUTCOMES = ("wrong", "broken", "refused", "service", "right")
SERVICE = (None, 413, 429, 502, 503, 504)  # a service's own limits: size, time, load
BOILERPLATE = "prequire"  # Luau's benchmark programs all begin with this helper
ROUNDS = 2000  # of the bootstrap
EMPTY = (b"return\n", b"return {}\n")  # a program that is taken for one of these shows nothing
LEAST_NOTICED = 0.3  # of the planted errors: below this the tests are broken
ASKED = "-3, -0.0, 0, 2.5"  # what the driver of generated programs asks, beside 1/0 and 0/0

# Where the modules come from: Luau repositories of the 90 days before the freeze.
GITHUB = ("https://api.github.com/search/repositories?per_page=100&page={}"
          "&q=language:Luau+created:{}..{}+stars:%3E=2+fork:false")
FOREIGN = re.compile(r"(^|/)(_?packages|devpackages|serverpackages|_index|node_modules|vendor|third_?party|tests?|__tests__)/"
                     r"|\.(spec|test|d)\.luau?$", re.I)  # other people's code, and tests
JUNK = ("i v k self x y a b name value index key result n t callback data config props state count node item "
        "player part event").split()

# Index 1.1.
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
RELIABILITY = 10
STRICT = ("run", "strip", "fuzz", "emi", "valid")
TOKEN_BUDGET = 16_000_000
# Counters a tool made up, by role (`v1`, `arg1`, `Argument1`) or by type
# (`num1`, `tbl1`, `Table1`).
GENERATED = re.compile(r"^(?:[vp]|(?:v|p|var|arg|args|l|u|r|reg|upval|upv|loc|local|tmp|unk|val|slot|t|a|f|fn|func|n|num|int|str|tbl|bool)_?\d+_?"
                       r"|(?:Value|Argument|Table|Index|Boolean|Number|Key|Condition|String|Function)\d+)$")

# A block comment, or (group 2) what may hold the same characters and is not one.
BLOCK_COMMENT = re.compile(r"""--\[(=*)\[.*?\]\1\]|(--[^\n]*|\[(=*)\[.*?\]\3\]"""
                           r"""|"(?:\\.|[^"\\])*"|'(?:\\.|[^'\\])*'|`(?:\\.|[^`\\])*`)""", re.S)
# The words of a program: comments and strings whole, then names, numbers, signs.
WORD = re.compile(BLOCK_COMMENT.pattern + r"|[A-Za-z_]\w*|\d[\w.]*|<=|>=|==|~=|\.\.+|->|[-+*/%^<>\n]", re.S)
# One wrong word: what `planted` writes in place of another.
WRONG = {"<": "<=", "<=": "<", ">": ">=", ">=": ">", "==": "~=", "~=": "==", "and": "or", "or": "and",
         "+": "-", "-": "+", "*": "/", "true": "false", "false": "true", "not": ""}


def digest(data: bytes) -> str:
    return hashlib.sha256(data).hexdigest()


def put(path: Path, data: bytes):
    """Write a file whole or not at all; two jobs may write the same one."""
    path.parent.mkdir(parents=True, exist_ok=True)
    temporary = path.with_name(f"{path.name}.{os.getpid()}.{threading.get_ident()}.tmp")
    temporary.write_bytes(data)
    try:
        os.replace(temporary, path)
    except PermissionError:
        # Windows: the other job wrote the same bytes and has them open.
        if not path.exists():
            raise
        temporary.unlink()


def save(path: Path, value):
    put(path, (json.dumps(value, indent=1, ensure_ascii=False) + "\n").encode())


def read(path: Path):
    return json.loads(path.read_text(encoding="utf-8"))


def keep(journal: Path, jobs, work, pool):
    """{key: work(job)} for {key: job}. Each result is written down as it
    comes: a stage that was cut short goes on where it stopped."""
    done = {}
    if journal.exists():
        for line in journal.read_text(encoding="utf-8").splitlines():
            with contextlib.suppress(ValueError):  # a line cut short
                key, value = json.loads(line)
                done[key] = value
    journal.parent.mkdir(parents=True, exist_ok=True)
    with journal.open("a", encoding="utf-8", newline="\n") as file:
        file.write("\n")
        futures = {pool.submit(work, job): key for key, job in jobs.items() if key not in done}
        try:
            for future in concurrent.futures.as_completed(futures):
                done[futures[future]] = future.result()
                file.write(json.dumps([futures[future], future.result()]) + "\n")
                file.flush()
        except BaseException:
            pool.shutdown(cancel_futures=True)
            raise
    return {key: done[key] for key in jobs}


class Bench:
    """The compiler, the test VM and the drivers of a plan."""

    def __init__(self, out, tools, flags, asked=ASKED):
        self.out, self.flags, self.seen, self.lock = out, flags, {}, threading.Lock()
        self.asking = FUZZ_DRIVER.replace(ASKED, asked)
        self.compiler, self.vm, self.ast = (Path(tools[name]["path"]) for name in ("compiler", "vm", "ast"))

    @classmethod
    def of(cls, out, plan):
        # Plans of the first version turned the flags of their compiler off.
        return cls(out, plan["tools"], plan.get("flags", ["--fflags=false"]), plan.get("asked", ASKED))

    def compile(self, source, level, debug, vector=False):
        flags = [*self.flags, *(["--vector-lib=vector", "--vector-ctor=create"] if vector else [])]
        result = subprocess.run([str(self.compiler), "--binary", *flags, f"-O{level}", f"-g{debug}", str(source)],
                                capture_output=True, timeout=60)
        if result.returncode or not result.stdout or result.stdout[0] == 0:
            return None
        return result.stdout

    def input(self, sha):
        return self.out / "inputs" / (sha + ".luaubc")

    def inputs(self, case):
        """The chunks of a case that a tool decompiles."""
        return [self.input(sha) for sha in (case["input"], *case.get("modules", []))]

    def fixed(self, case):
        """Modules of a variant: they stay as compiled."""
        return [self.input(sha) for sha in case.get("fixed_modules", [])]

    def driver(self, text, vector=False):
        path = self.out / "drivers" / (digest(text.encode())[:16] + ".luaubc")
        with self.lock:
            if not path.exists():
                put(path.with_suffix(".luau"), text.encode())
                put(path, self.compile(path.with_suffix(".luau"), 1, 1, vector))
        return path

    def compare(self, names, original, recovered, traces=("true", "false")):
        """Whether two real programs do the same. A busy machine can push a
        run past its time limit, so a difference must show twice."""
        drivers = [self.world(names, trace) for trace in traces]
        return any(compare(self.vm, drivers, original, recovered, seen)[0] == "pass" for seen in (self.seen, None))

    def world(self, names, trace):
        """The driver that runs a program with these modules."""
        return self.driver(DRIVER.replace("LIMIT", str(CALL_LIMIT)).replace("MODULES", names).replace("TRACE", trace))

    def finishes(self, case):
        """Whether a real program comes to its end without an error."""
        lines, _, _ = observe(self.vm, self.world(case["drivers"], "false"), self.inputs(case) + self.fixed(case))
        return bool(lines) and lines[-1].startswith("chunk ok=true")

    def generated(self, chunk):
        """What a generated program prints, by hash; None if it does not end well."""
        try:
            result = subprocess.run([str(self.vm), str(chunk), str(self.driver(self.asking, vector=True))],
                                    capture_output=True, timeout=30)
        except subprocess.TimeoutExpired:
            return None
        text = result.stdout.decode("utf-8", "replace").replace("\r\n", "\n")
        return None if result.returncode or "not enough memory" in text else digest(comparable(text).encode())

    def same(self, case, chunks, traces=("true", "false")):
        """Whether `chunks` do what the inputs of the case do."""
        if [c.read_bytes() for c in chunks] == [c.read_bytes() for c in self.inputs(case)]:
            return True
        if case["suite"] == "fuzz":
            want = case["reference"]  # the text itself in plans of the first version
            want = want if len(want) == 64 else digest(want.encode())
            return any(self.generated(chunks[0]) == want for _ in range(2))
        fixed = self.fixed(case)
        return self.compare(case["drivers"], self.inputs(case) + fixed, chunks + fixed, traces)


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


def called(body):
    """The names a function body calls, in order, not in the functions inside it."""
    names = []

    def visit(node):
        if isinstance(node, list):
            for item in node:
                visit(item)
            return
        if not isinstance(node, dict) or node.get("type") == "AstExprFunction":
            return
        if node.get("type") == "AstExprCall":
            callee = node["func"]
            kind = callee.get("type")
            names.append(callee["local"]["name"] if kind == "AstExprLocal" else callee.get("global") if kind == "AstExprGlobal"
                         else callee.get("index") if kind == "AstExprIndexName" else None)
        for value in node.values():
            visit(value)

    visit(body)
    return names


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


# ---------------------------------------------------------------- freeze

def scripts():
    """The files that make and judge a round, by hash."""
    here = Path(__file__).parent
    return {name: digest((here / name).read_bytes().replace(b"\r\n", b"\n")) for name in (
        "dix.py", "fuzz_roundtrip.py", "emi_fuzz.py", "check_bench_runtime.py", "source_fidelity.py",
        "benchmark_vm/main.cpp")}


HARNESS = digest(json.dumps(scripts()).encode())[:8]  # results of other scripts are not taken for ours


def identify(spec, parts=()):
    """What `--tool Name=command` names, with a hash of the files in the
    command and of those `--part Name=path` adds: what a script starts or loads."""
    label, _, command = spec.partition("=")
    if not command:
        raise SystemExit("--tool takes Name=command")
    tool = shlex.split(command, posix=False)
    files = [Path(word) for word in tool if Path(word).is_file()]
    for part in (Path(path) for name, _, path in (part.partition("=") for part in parts) if name == label):
        files += sorted(file for file in part.rglob("*") if file.is_file()) or [part]
    return dict(label=label, command=tool, kind="api" if tool[0] in ("http-raw", "http-json") else "cli",
                sha256=digest(b"".join(file.read_bytes() for file in files)) if files else None)


def freeze(args):
    """Tools and scripts, written down before anybody knows the seed. Its other
    half, the salt, stays secret until every tool has answered: with the seed a
    web service could draw the inputs and their sources itself."""
    if (args.out / "freeze.json").exists():
        raise SystemExit("already frozen; use another --out")
    salt = secrets.token_hex(16)
    put(args.out / "salt.txt", salt.encode())
    save(args.out / "freeze.json", dict(
        frozen_utc=time.strftime("%Y-%m-%dT%H:%M:%SZ", time.gmtime()), seed_from=args.seed_from, salt_sha256=digest(salt.encode()),
        luau={name: dict(path=str(getattr(args, name)), sha256=digest(getattr(args, name).read_bytes()))
              for name in ("compiler", "vm", "ast", "labeled") if getattr(args, name)},
        scripts=scripts(), tools={tool["label"]: tool for tool in (identify(spec, args.part) for spec in args.tool)}))


def unfrozen(out, plan):
    """What is not as it was written down before the seed was known."""
    if not (out / "freeze.json").exists():
        return ["no freeze.json"]
    frozen, now = read(out / "freeze.json"), scripts()
    tools = [read(path) for path in sorted((out / "tools").glob("*/identity.json"))]
    return [*(name for name in now if now[name] != frozen["scripts"].get(name)),
            *(name for name, tool in plan["tools"].items() if tool != frozen.get("luau", {}).get(name)
              or digest(Path(tool["path"]).read_bytes()) != tool["sha256"]),
            *(tool["label"] for tool in tools if tool["kind"] != "control" and tool != frozen["tools"].get(tool["label"])),
            *(["freeze.json"] if plan["freeze"] != digest((out / "freeze.json").read_bytes()) else [])]


# ---------------------------------------------------------------- prepare

def program(seed, size):
    """(text, families) of a generated program. It prints a table's key 0
    without a sign: 0 and -0 are one key, whichever was written first."""
    units, families = generate(seed, size)
    return source_of(units).replace("describe(key)", "describe(if key == 0 then 0 else key)"), families


def fetch(url):
    request = urllib.request.Request(url, headers={"User-Agent": "decompiler-benchmark/1.0"})
    for attempt in range(5):
        try:
            with urllib.request.urlopen(request, timeout=60) as response:
                return response.read(30_000_000)
        except urllib.error.HTTPError as error:
            if error.code not in (403, 429) or attempt == 4:
                raise
            time.sleep(60)  # GitHub counts searches by the minute


def draw_modules(out, frozen, seed, bench, count):
    """`count` files, at most three of one repository, in an order the seed
    decides: open source Luau written lately, so that no tool was made with it.
    modules.json says where each comes from."""
    until = datetime.date.fromisoformat(frozen["frozen_utc"][:10])
    order = lambda text: digest(f"{seed}:{text}".encode())
    found, files = [], {}
    for page in range(1, 11):
        rows = json.loads(fetch(GITHUB.format(page, until - datetime.timedelta(90), until)))["items"]
        found += [row for row in rows if (row["license"] or {}).get("spdx_id", "NOASSERTION") != "NOASSERTION" and row["size"] < 20_000]
        if len(rows) < 100:
            break
    for repository in sorted((row["full_name"] for row in found), key=order):
        if len(files) >= count:
            break
        try:
            with tarfile.open(fileobj=io.BytesIO(fetch(f"https://codeload.github.com/{repository}/tar.gz/HEAD"))) as archive:
                commit = archive.pax_headers.get("comment")
                texts = {member.name.partition("/")[2]: archive.extractfile(member).read() for member in archive
                         if member.isfile() and member.name.endswith((".luau", ".lua")) and member.size < 200_000}
        except (OSError, tarfile.TarError) as error:
            print(f"{repository}: {error}", flush=True)
            continue
        taken = 0
        for name in sorted((name for name in texts if not FOREIGN.search(name)), key=lambda name: order(f"{repository}/{name}")):
            text = texts[name]
            path = out / "modules" / repository.replace("/", ".").replace("__", "_") / (digest(text)[:16] + ".luau")
            if taken == 3 or digest(text) in files or sum(bool(line.strip()) for line in text.splitlines()) < 20:
                continue
            put(path, text)
            try:
                names = bindings(parse_ast(bench.ast, path)) if bench.compile(path, 2, 1) else []
            except ValueError:
                names = []
            if 5 * sum(bool(GENERATED.match(name)) for name in names) >= len(names):  # none, or written by a decompiler
                path.unlink()
                continue
            files[digest(text)] = dict(repository=repository, commit=commit, file=name, path=path.relative_to(out).as_posix())
            taken += 1
    save(out / "modules.json", files)


def prepare(args):
    out, frozen = args.out, read(args.out / "freeze.json")
    if (out / "plan.json").exists():
        raise SystemExit("plan already frozen; use another --out")
    if frozen["scripts"] != scripts():
        raise SystemExit("the scripts are not those of freeze.json")
    seed = f"{args.seed}-{(out / 'salt.txt').read_text()}"
    tools, rng = frozen["luau"], random.Random(f"{seed}:asked")
    # A tool may run its input; it does not know what the test will ask.
    asked = f"{rng.randint(-99, -2)}, -0.0, 0, {rng.randint(2, 99) + 0.25}, {rng.randint(2, 99)}"
    bench = Bench(out, tools, [], asked)
    if not (out / "modules.json").exists():
        draw_modules(out, frozen, seed, bench, args.modules)
    cases, sources = [], {}

    def stash(raw):
        sha = digest(raw)
        if not bench.input(sha).exists():
            put(bench.input(sha), raw)
        return sha

    def add_source(key, path):
        put(out / "sources" / (key + ".luau"), path.read_bytes())
        sources[key] = f"sources/{key}.luau"

    def label_of(path, root):
        return path.resolve().relative_to(root.resolve()).with_suffix("").as_posix().replace("/", "__")

    # Benchmark programs and their variants.
    def program_job(path):
        label, needed = label_of(path, args.bench), requirements(path, {})
        common = dict(program=label, drivers=", ".join(json.dumps(name) for name in needed))
        rows, chunks = [], {}
        for level, debug in PROFILES:
            raws = [bench.compile(file, level, debug) for file in (path, *needed.values())]
            if None in raws:
                return []
            chunk, *modules = map(stash, raws)
            chunks[level, debug] = modules
            rows.append(dict(id=f"run-{label}-O{level}g{debug}", suite="run" if debug else "strip", **common,
                             opt=level, debug=debug, input=chunk, modules=modules,
                             source=label if (level, debug) == (2, 1) else None))
        for name, file in ((label, path), *((label_of(file, args.bench), file) for file in needed.values())):
            add_source(name, file)
        rng = random.Random(f"{seed}:{label}")
        for variant in range(args.emi_variants):
            level, debug = ((2, 1), (2, 0))[variant % 2]
            steps = mutants(path.read_bytes(), bench.ast, rng, rng.randint(2, args.emi_operators))
            if not steps:
                continue
            mutant = out / "work" / f"{label}-emi{variant}.luau"
            put(mutant, steps[-1][0])
            raw = bench.compile(mutant, level, debug)
            if raw:
                rows.append(dict(id=f"emi-{label}-{variant}", suite="emi", **common, opt=level, debug=debug,
                                 input=stash(raw), fixed_modules=chunks[level, debug], operators=[d for _, d in steps]))
        return rows

    # Typed random programs, each at one level.
    def generated_job(number):
        own = random.Random(f"{seed}:{number}").getrandbits(48)
        size = SIZES[number % len(SIZES)]
        source, families = program(own, size)
        text = out / "work" / f"fuzz{own}.luau"
        put(text, source.encode())
        level, debug = random.Random(own).choice(LEVELS)
        raw = bench.compile(text, level, debug, vector=True)
        reference = raw and bench.generated(bench.input(stash(raw)))
        return [dict(id=f"fuzz-{own}", suite="fuzz", size=size, opt=level, debug=debug, input=digest(raw),
                     families=families, reference=reference)] if reference else []

    # Modules: read, never run.
    def module_job(path):
        label = "public__" + label_of(path, out / "modules")
        add_source(label, path)
        return [dict(id=f"public-{label}-O2g1", suite="public", program=label, opt=2, debug=1,
                     input=stash(bench.compile(path, 2, 1)), source=label)]

    files = [p for p in sorted(args.bench.rglob("*")) if p.suffix in (".lua", ".luau") and p.name != "bench_support.lua"]
    with concurrent.futures.ThreadPoolExecutor(args.workers) as pool:
        for job, items in ((program_job, files), (generated_job, range(args.programs)),
                           (module_job, sorted((out / "modules").rglob("*.luau")))):
            cases.extend(row for rows in pool.map(job, items) for row in rows)
            print(f"{job.__name__}: {len(cases)} inputs so far", flush=True)
        pairs = [row for rows in pool.map(lambda case: inline_pairs(tools, out / sources[case["source"]], case["id"]),
                                          [c for c in cases if c.get("source")]) for row in rows] if "labeled" in tools else []

    save(out / "plan.json", dict(
        schema=SCHEMA, created_utc=time.strftime("%Y-%m-%dT%H:%M:%SZ", time.gmtime()), seed=seed, asked=asked,
        freeze=digest((out / "freeze.json").read_bytes()), tools=tools, flags=[],
        sources=sources, cases=cases, inline_pairs=pairs,
        contract="Drawn after the tools were frozen, before any of them ran. Raw Luau bytecode (key 1). Every output is "
                 "compiled again unchanged at the level of its input. The benchmark programs are public and were seen in "
                 "Tovek's development, and the generator is Tovek's; generated programs, variants and modules are new."))
    check(args)


def inline_pairs(tools, path, case):
    """Which calls Luau inlined, from the labels a patched compiler prints."""
    from bytecode_roundtrip import parse_chunk
    from inline_oracle import compile_labeled
    try:
        raw, events = compile_labeled(tools["compiler"]["path"], tools["labeled"]["path"], path, 2, 1, ())
    except (ValueError, subprocess.SubprocessError, OSError):
        return []
    chunk = parse_chunk(raw, 1)
    names = ["<main>" if index == chunk.main else (chunk.strings[p.name - 1].decode(errors="replace") if p.name else None)
             for index, p in enumerate(chunk.protos)]
    seen = collections.Counter((e["owner"], e["helper"]) for e in events if e["depth"] == 0)
    owners = functions(parse_ast(Path(tools["ast"]["path"]), path))
    rows = []
    for (owner, helper), copies in sorted(seen.items()):
        if names[owner] and names[helper]:
            source_calls = sum(called(body).count(names[helper]) for body in owners.get(names[owner], []))
            if source_calls:
                rows.append(dict(case=case, owner=names[owner], helper=names[helper], copies=copies,
                                 source_calls=source_calls))
    return rows


# ---------------------------------------------------------------- check

def file_of(case, place, texts):
    """The file of a real program at a place of its case: first the program, then the modules it loads."""
    return Path(texts[case["modules"][place - 1]]).stem if place else case["program"]


def check(args):
    """Leaves out inputs whose own source does not agree with itself, finds the
    files a run says something about, and plants errors to see how many the
    tests notice. No decompiler takes part. The answers stand in checked.json;
    plan.json stays as it is."""
    out, plan = args.out, read(args.out / "plan.json")
    bench = Bench.of(out, plan)

    def text_of(case):
        if case["suite"] == "fuzz":
            return out / "work" / (case["id"].replace("-", "") + ".luau")
        label, _, variant = case["id"].removeprefix("emi-").rpartition("-")
        return out / "work" / f"{label}-emi{variant}.luau"

    groups = collections.defaultdict(list)  # the cases one text answers for
    for case in plan["cases"]:
        if case["suite"] != "public":
            groups[case["program"] if case["suite"] in ("run", "strip") else case["id"]].append(case)
    with concurrent.futures.ThreadPoolExecutor(args.workers) as pool:
        # The text of each input: every text is compiled again and must give those bytes.
        jobs = [(path, *profile) for path in sorted((out / "sources").iterdir()) for profile in PROFILES]
        jobs += [(text_of(c), c["opt"], c["debug"], c["suite"] == "fuzz") for c in plan["cases"]
                 if c["suite"] in ("emi", "fuzz")]
        texts = {}
        for (path, *_), raw in zip(jobs, pool.map(lambda job: bench.compile(*job), jobs)):
            texts.setdefault(digest(raw or b""), path.relative_to(out).as_posix())
        lost = {sha for c in plan["cases"] for sha in (c["input"], *c.get("modules", []))} - texts.keys()
        if lost:
            raise SystemExit(f"no text for {len(lost)} inputs: RUN needs the folders sources and work of its prepare")

        def agrees(case, level, debug, change=lambda text: text):
            """Whether the text of a case does the same at another level."""
            with tempfile.TemporaryDirectory(prefix="dix_", ignore_cleanup_errors=True) as folder:
                chunks = []
                for number, sha in enumerate((case["input"], *case.get("modules", []))):
                    path, target = Path(folder) / f"{number}.luau", Path(folder) / f"{number}.luaubc"
                    path.write_bytes(change((out / texts[sha]).read_bytes()))
                    raw = bench.compile(path, level, debug, case["suite"] == "fuzz")
                    if raw is None:
                        return False
                    target.write_bytes(raw)
                    chunks.append(target)
                return bench.same(case, chunks)

        def disagrees(cases):
            case = cases[0]
            for level, debug in LEVELS:
                if not agrees(case, level, debug):
                    return f"-O{level} -g{debug}"
            return None if agrees(case, case["opt"], case["debug"], moved) else "moved lines"

        reasons = keep(out / f"checked-{HARNESS}.jsonl", groups, disagrees, pool)
        kept = {key: cases for key, cases in groups.items() if not reasons[key]}

        def shows(places, text, traces=("true", "false")):
            """Whether a run of a program notices this text in place of its
            file; None for one that compiles to the same or not at all."""
            case, place = places[0]
            with tempfile.TemporaryDirectory(prefix="dix_", ignore_cleanup_errors=True) as folder:
                path, chunk = Path(folder) / "text.luau", Path(folder) / "text.luaubc"
                path.write_bytes(text)
                raw = bench.compile(path, case["opt"], case["debug"], case["suite"] == "fuzz")
                if not raw or raw == bench.inputs(case)[place].read_bytes():
                    return None
                chunk.write_bytes(raw)
                for case, place in places:
                    chunks = bench.inputs(case)
                    chunks[place] = chunk
                    if not bench.same(case, chunks, traces):
                        return True
                return False

        def notices(places):
            """For some errors planted in a file, whether the runs show them."""
            case, place = places[0]
            text = (out / texts[bench.inputs(case)[place].stem]).read_bytes()
            errors = planted(text, random.Random(digest(text)), 1 if case["suite"] == "fuzz" else 3)
            return [seen for seen in (shows(places, error) for error in errors) if seen is not None]

        runs = {key: next(c for c in cases if c["source"]) for key, cases in kept.items() if cases[0]["suite"] == "run"}
        stops = [key for key, ends in zip(runs, pool.map(bench.finishes, runs.values())) if not ends]
        part_of = collections.defaultdict(list)  # {file: [(program, place)]}
        for case in (case for key, case in runs.items() if key not in stops):
            for place in range(1 + len(case["modules"])):
                part_of[file_of(case, place, texts)].append((case, place))
        # A file counts when what the programs print is not the same without it.
        tells = keep(out / f"tells-{HARNESS}.jsonl", part_of, lambda places:
                     all(shows(places, text, ("false", "false")) for text in EMPTY), pool)
        real = [name for name in part_of if tells[name]]
        generated = [key for key, cases in kept.items() if cases[0]["suite"] == "fuzz"][:300]
        noticed = {}
        for kind, files in (("real", {name: part_of[name] for name in real}),
                            ("generated", {key: [(kept[key][0], 0)] for key in generated})):
            answers = keep(out / f"planted-{HARNESS}.jsonl", files, notices, pool).values()
            noticed[kind] = [sum(map(sum, answers)), sum(map(len, answers))]
    for kind, (seen, count) in noticed.items():
        if seen < LEAST_NOTICED * count:
            raise SystemExit(f"of {count} errors planted in {kind} programs only {seen} are noticed: the tests are broken")
    left_out = {case["id"]: reasons[key] for key, cases in groups.items() for case in cases if reasons[key]}
    save(out / "checked.json", dict(plan=digest((out / "plan.json").read_bytes()), harness=HARNESS, left_out=left_out,
                                    stops=stops, real=real, planted=noticed, texts=texts))
    print(f"left out: {len(left_out)} of {len(plan['cases'])} inputs; of {len(runs)} programs {len(stops)} end in an error of "
          f"their own; {len(real)} of {len(part_of)} files count; planted errors noticed: {noticed}", flush=True)


def moved(text):
    """The same program with every line further down than before."""
    return WORD.sub(lambda word: word[0] * 2 if word[0] == "\n" else word[0], text.decode("latin-1")).encode("latin-1")


def planted(text, rng, count):
    """Texts with one word changed each: a sign, a truth value, a number."""
    text = text.decode("latin-1")
    spots = [word for word in WORD.finditer(text) if word[0] in WRONG or re.fullmatch(r"\d{1,3}", word[0])]
    return [(text[:word.start()] + (WRONG[word[0]] if word[0] in WRONG else str(int(word[0]) + 1)) + text[word.end():])
            .encode("latin-1") for word in rng.sample(spots, min(count, len(spots)))]


def checked(out, plan):
    path = out / "checked.json"
    if not path.exists() or read(path)["plan"] != digest((out / "plan.json").read_bytes()) or read(path)["harness"] != HARNESS:
        raise SystemExit("run `check` first: it says which inputs count")
    return read(path)


# ---------------------------------------------------------------- collect

def slug(label):
    return re.sub(r"[^a-z0-9]+", "-", label.lower()).strip("-")


def inputs_of(plan, left_out):
    return sorted({sha for c in plan["cases"] if c["id"] not in left_out for sha in (c["input"], *c.get("modules", []))})


def collect(args):
    plan = read(args.out / "plan.json")
    inputs = inputs_of(plan, checked(args.out, plan)["left_out"])
    frozen = read(args.out / "freeze.json")["tools"] if (args.out / "freeze.json").exists() else None
    for identity in (identify(spec, args.part) for spec in args.tool):
        label, tool = identity["label"], identity["command"]
        if frozen is not None and frozen.get(label) != identity:
            raise SystemExit(f"{label}: not as in freeze.json")
        folder = args.out / "tools" / slug(label)
        folder.mkdir(parents=True, exist_ok=True)
        if (folder / "identity.json").exists() and read(folder / "identity.json")["sha256"] != identity["sha256"]:
            raise SystemExit(f"{label}: another executable collected into this folder")
        save(folder / "identity.json", identity)
        service = Service(tool, args.rpm) if identity["kind"] == "api" else None
        command = [str(Path(word).resolve()) if Path(word).is_file() else word for word in tool]

        def job(sha):
            receipt = folder / (sha + ".json")
            # A busy machine may be why an input took too long: another `collect` tries it again.
            if receipt.exists() and read(receipt)["status"] != "timeout":
                return read(receipt)
            chunk, output = args.out / "inputs" / (sha + ".luaubc"), folder / (sha + ".luau")
            if service:
                row = service.decompile(chunk, output, args.timeout)
            else:
                # The tool sees its input alone: the folder of the round holds the sources.
                with tempfile.TemporaryDirectory(prefix="dix_", ignore_cleanup_errors=True) as alone:
                    given, made = Path(alone) / "input.luaubc", Path(alone) / "output.luau"
                    given.write_bytes(chunk.read_bytes())
                    status, seconds = decompile(command, given, made, args.timeout, alone)
                    if made.exists():
                        if b" names from there" in made.read_bytes()[:2000]:
                            raise SystemExit(f"{label} looks names up in a table of public libraries: run it with --no-library-names")
                        put(output, made.read_bytes())
                row = dict(status=status, seconds=seconds)
            if receipt.exists() and row["status"] != "timeout":
                for journal in folder.glob("*.jsonl"):
                    journal.unlink(missing_ok=True)  # it was scored without this output
            save(receipt, row)
            return row

        start = time.perf_counter()
        with concurrent.futures.ThreadPoolExecutor(4 if service else args.workers) as pool:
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


# ---------------------------------------------------------------- controls

def renamed(text, tree, new):
    """`text` with every variable called what `new(number, name, function)`
    says; `function` marks a local function. A name the text does not spell
    where it is declared (the `self` of a method) stays."""
    starts, spots, functions = line_starts(text), [], set()
    numbers = {}

    def visit(node):
        if isinstance(node, list):
            for item in node:
                visit(item)
        elif isinstance(node, dict):
            kind = node.get("type")
            if kind in ("AstLocal", "AstExprLocal"):
                local = node if kind == "AstLocal" else node["local"]
                numbers.setdefault((local["name"], local["location"]), len(numbers))
                spots.append((*span(node, starts), local))
            if kind == "AstStatLocalFunction":
                functions.add(node["name"]["location"])
            if kind != "AstExprLocal":
                for value in node.values():
                    visit(value)

    visit(tree)
    spelled = lambda node: text[slice(*span(node, starts))] == node["name"].encode()
    for begin, end, local in sorted(spots, key=lambda spot: -spot[0]):
        name = local["name"]
        if spelled(local) and text[begin:end] == name.encode():
            text = text[:begin] + new(numbers[name, local["location"]], name, local["location"] in functions).encode() + text[end:]
    return text


def shuffled(text, tree):
    """The text with its variable names handed round: right code, wrong names.
    A name that is also a global keeps its place, or it would hide that one."""
    names, taken = set(), {"_", "self"}

    def visit(node):
        for value in node if isinstance(node, list) else node.values() if isinstance(node, dict) else ():
            visit(value)
        if isinstance(node, dict) and node.get("type") == "AstLocal":
            names.add(node["name"])
        if isinstance(node, dict) and node.get("type") == "AstExprGlobal":
            taken.add(node["global"])

    visit(tree)
    order = sorted(names - taken)
    random.Random(digest(text)).shuffle(order)
    following = dict(zip(order, order[1:] + order[:1]))
    return renamed(text, tree, lambda number, name, function: following.get(name, name))


def controls(args, plan, facts):
    """Rows of known worth, as tools whose outputs are made here: the source,
    the source with other names, nothing, and (`--junk`) a tool that declares
    names it does not need."""
    out, ast = args.out, Path(plan["tools"]["ast"]["path"])
    inputs = inputs_of(plan, facts["left_out"])
    source = lambda sha: (out / facts["texts"][sha]).read_bytes()
    parsed = lambda sha: parse_ast(ast, out / facts["texts"][sha])
    rows = {"Source": source,
            "Source, names v1": lambda sha: renamed(source(sha), parsed(sha), lambda number, name, function:
                                                    name if function or name == "_" else f"v{number + 1}"),
            "Source, names shuffled": lambda sha: shuffled(source(sha), parsed(sha)),
            "return nil": lambda sha: b"return nil\n"}
    if args.junk:
        collected = out / "tools" / slug(args.junk)

        def junk(sha):
            path = collected / (sha + ".luau")
            if read(collected / (sha + ".json"))["status"] != "output":
                return b""
            text = path.read_bytes()
            try:
                body = parse_ast(ast, path)["body"]
            except ValueError:
                return text
            begin = span(body[0], line_starts(text))[0] if body else len(text)
            return text[:begin] + f"do local {', '.join(JUNK)} end ".encode() + text[begin:]
        rows[f"{args.junk}, junk names"] = junk
    for label, make in rows.items() if args.index == "2" else [("Source", source)]:
        folder = out / "tools" / slug(label)
        if (folder / "identity.json").exists():
            continue

        def write(sha):
            text = make(sha)
            put(folder / (sha + ".luau"), text)
            save(folder / (sha + ".json"), dict(status="output" if text else "empty", seconds=0))

        with concurrent.futures.ThreadPoolExecutor(args.workers) as pool:
            list(pool.map(write, inputs))
        save(folder / "identity.json", dict(label=label, command=[], kind="control", sha256=None))


# ---------------------------------------------------------------- score

class Outputs:
    """What one tool wrote, compiled again."""

    def __init__(self, bench, folder):
        self.bench, self.folder = bench, folder
        self.identity = read(folder / "identity.json")
        self.label, self.kind = self.identity["label"], self.identity.get("kind", "cli")
        self.receipts = {p.stem: read(p) for p in folder.glob("*.json") if len(p.stem) == 64}

    def text(self, sha):
        return self.folder / (sha + ".luau")

    def rebuilt(self, sha, case):
        """The output compiled again at the level of its input, or None. `-g2`
        keeps locals that `-g1` folds: a closure is new or shared by that."""
        if self.receipts[sha]["status"] != "output":
            return None
        vector = case["suite"] == "fuzz"
        target = self.folder / "rebuilt" / f"{sha}-O{case['opt']}g{case['debug']}{'v' if vector else ''}.luaubc"
        if not target.exists():
            put(target, self.bench.compile(self.text(sha), case["opt"], case["debug"], vector) or b"")
        return target if target.stat().st_size else None

    def outcome(self, job):
        """One of OUTCOMES for a case and the places of the files looked at."""
        case, places = job
        chunks = self.bench.inputs(case)
        for place in places:
            sha = chunks[place].stem
            receipt = self.receipts[sha]
            if receipt["status"] != "output":
                return "service" if "http" in receipt and receipt["http"] in SERVICE else "refused"
            chunks[place] = self.rebuilt(sha, case)
        if None in chunks:
            return "broken"
        return "right" if case["suite"] == "public" or self.bench.same(case, chunks) else "wrong"


def looks(case, together=False):
    """{key: (case, places)}: each file of a case alone while the others stay as
    Luau compiled them, so that a wrong module is one failure and not one for
    every program that loads it; `together` as in index 1.1."""
    places = range(1 + len(case.get("modules", [])))
    if len(places) == 1:
        return {case["id"]: (case, (0,))}
    return {f"{case['id']}/{','.join(map(str, some))}": (case, some)
            for some in ([tuple(places)] if together else [(place,) for place in places])}


def tools_of(args, plan, jobs):
    """(outputs, {key: outcome}) of every tool, the source first: a test it
    does not pass is no test, and scoring stops there."""
    bench = Bench.of(args.out, plan)
    folders = [path.parent for path in (args.out / "tools").glob("*/identity.json")]
    for folder in sorted(folders, key=lambda folder: (folder.name != "source", folder.name)):
        outputs = Outputs(bench, folder)
        missing = {chunk.stem for case, _ in jobs.values() for chunk in bench.inputs(case)} - outputs.receipts.keys()
        if missing:
            raise SystemExit(f"{outputs.label}: {len(missing)} inputs not collected")
        with concurrent.futures.ThreadPoolExecutor(args.workers) as pool:
            outcomes = keep(folder / f"outcomes-{HARNESS}.jsonl", jobs, outputs.outcome, pool)
        if folder.name == "source":
            demand(all(outcome == "right" for outcome in outcomes.values()), outcomes)
        yield outputs, outcomes


def demand(holds, found):
    if not holds:
        raise SystemExit(f"the source itself does not get full marks: {[(k, v) for k, v in found.items() if v not in ('right', 1)][:10]}")


def read_files(args, plan, outputs, work, name):
    """{source: work(job)} of every file compared with its source, in processes."""
    helpers = collections.defaultdict(list)
    for pair in plan["inline_pairs"]:
        helpers[pair["case"]].append((pair["owner"], pair["helper"]))
    left_out = checked(args.out, plan)["left_out"]
    jobs = {case["source"]: (plan["tools"]["ast"]["path"], str(args.out / plan["sources"][case["source"]]),
                             str(outputs.text(case["input"])) if outputs.rebuilt(case["input"], case) else None,
                             helpers[case["id"]])
            for case in plan["cases"] if case.get("source") and case["id"] not in left_out}
    with concurrent.futures.ProcessPoolExecutor(args.workers) as pool:
        return keep(outputs.folder / f"{name}-{HARNESS}.jsonl", jobs, work, pool)


def measure(job):
    """Struct, Names and the inlined calls of one file; None: nothing to read."""
    ast, source, output, pairs = job
    if output is None:
        return None
    sys.setrecursionlimit(20_000)
    source, output = parse_ast(ast, source), parse_ast(ast, output)
    return likeness(source, output) | dict(inline=inline(source, output, pairs))


def inline(source, output, pairs):
    """F1 of the calls Luau inlined, each in its place: the same call at the
    same point of what its caller calls. None for a file without any."""
    helpers = collections.defaultdict(set)
    for owner, helper in pairs:
        if helper != BOILERPLATE:
            helpers[owner].add(helper)
    left, right, both = functions(source), functions(output), 0
    calls = lambda owners, owner: [name for body in owners.get(owner, []) for name in called(body)]
    want = sum(name in helpers[owner] for owner in list(helpers) for name in calls(left, owner))
    got = sum(name in helpers[owner] for owner in list(helpers) for name in calls(right, owner))
    for owner in helpers:
        a = calls(left, owner)
        both += sum(a[i] in helpers[owner] for i, _ in common_subsequence(a, calls(right, owner)))
    return 2 * both / (want + got) if want else None


def points(items, failed):
    """25 for every factor of ten of right items for each failure."""
    return min(100.0, 25 * math.log10((items + 1) / (failed + 1)))


def totals(row, draw, sizes, luck=None):
    """Index, Correct (and its halves), Struct and Names over `draw`: {kind:
    {item: times}}, for as many items as `sizes` says. With `luck` (0..1 for
    each half) every tool alike fails some more, as so many items cannot rule
    out: `1 - luck ** (1 / n)` is the exact bound for a tool nobody saw fail.
    The same for all, so a tool that is right wherever another is right is
    never drawn below it."""
    halves, right = {}, 1.0
    for kind in (kind for kind in ("real", "generated") if sizes[kind]):
        size = sizes[kind]
        failed = size * sum(draw[kind].get(item, 0) for item in row["failed"][kind]) / sum(draw[kind].values())
        unseen = size * (1 - luck[kind] ** (1 / size)) if luck else 0
        halves[kind] = points(size, min(size, failed + unseen))
        right = 1 - failed / size if kind == "real" else right

    def mean(values):
        times = sum(draw["module"].get(key, 0) for key in values)
        return 100 * right * sum(draw["module"].get(key, 0) * value for key, value in values.items()) / times if times else 0.0

    correct, struct, names = statistics.mean(halves.values()), mean(row["struct"]), mean(row["names"])
    readable = struct / 4 + names / 4
    return dict(index=correct / 2 + readable, correct=correct, struct=struct, names=names, **halves,
                without_generated=halves.get("real", 0) / 2 + readable)


def group_of(kind, item):
    """What errs together: the folder of a benchmark program, the repository of a module."""
    return item if kind == "generated" else item.rpartition("__")[0] if kind == "real" else item.split("__")[1]


def uncertainty(rows, items, seed):
    """The 95% interval of every number and the ranks a tool may have. All tools
    get the same draws of whole groups, so that a hard program moves them
    together; two tools are apart when 99% of the differences are."""
    rng, drawn = random.Random(seed), {label: [] for label in rows}
    groups = {kind: collections.defaultdict(list) for kind in items}
    for kind, names in items.items():
        for name in names:
            groups[kind][group_of(kind, name)].append(name)
    sizes = {kind: len(names) for kind, names in items.items()}
    for _ in range(ROUNDS):
        draw = {kind: collections.Counter(name for group in rng.choices(list(some.values()), k=len(some)) for name in group)
                for kind, some in groups.items()}
        luck = {"real": rng.random(), "generated": rng.random()}
        for label, row in rows.items():
            drawn[label].append(totals(row, draw, sizes, luck))
    ends = lambda values, tail: (sorted(values)[int(tail * ROUNDS)], sorted(values)[int((1 - tail) * ROUNDS)])
    for label, row in rows.items():
        row["interval"] = {}
        for key, value in row["scores"].items():
            low, high = ends([one[key] for one in drawn[label]], 0.025)
            row["interval"][key] = [min(low, value), max(high, value)]
    ranked = [label for label, row in rows.items() if row["kind"] != "control"]
    for label in ranked:
        apart = [ends([a["index"] - b["index"] for a, b in zip(drawn[label], drawn[other])], 0.005) for other in ranked if other != label]
        rows[label]["ranks"] = [1 + sum(high < 0 for _, high in apart), len(ranked) - sum(low > 0 for low, _ in apart)]


def score(args):
    if args.index == "1.1":
        return score_1(args)
    plan = read(args.out / "plan.json")
    facts = checked(args.out, plan)
    controls(args, plan, facts)
    items, jobs = {"real": {name: [] for name in facts["real"]}, "generated": {}, "module": {}}, {}  # {kind: {item: its keys}}
    for case in plan["cases"]:
        name, kind = case.get("program", case["id"]), {"fuzz": "generated", "public": "module"}.get(case["suite"], "real")
        if case["id"] in facts["left_out"] or name in facts["stops"]:  # one that stops at an error shows nothing
            continue
        for key, look in looks(case).items():
            item = file_of(case, look[1][0], facts["texts"]) if kind == "real" else name
            if kind != "real" or item in items["real"]:
                items[kind].setdefault(item, []).append(key)
                jobs[key] = look
    sizes = {case["id"]: case["size"] for case in plan["cases"] if case.get("size")}
    rows, whole = {}, None
    for outputs, outcomes in tools_of(args, plan, jobs):
        became = {kind: {name: min((outcomes[key] for key in keys), key=OUTCOMES.index) for name, keys in group.items()}
                  for kind, group in items.items()}
        right = {name for group in became.values() for name, outcome in group.items() if outcome == "right"}
        files = read_files(args, plan, outputs, measure, "files")
        whole = whole or files  # the source comes first
        # A file counts where the source has something to find; one that gives nothing to read gets 0.
        found = lambda key, names: {name: (files[name] or {}).get(key) or 0 for name in names if whole[name][key] is not None}
        mean = lambda key, names: 100 * statistics.mean(found(key, names).values()) if found(key, names) else None
        seconds = sorted(r["seconds"] for r in outputs.receipts.values() if r["status"] == "output")
        row = dict(label=outputs.label, kind=outputs.kind, files=files, outcomes=outcomes,
                   failed={kind: [name for name in group if name not in right] for kind, group in became.items()},
                   struct=found("struct", items["module"]), names=found("names", items["module"]),
                   counts={kind: collections.Counter(group.values()) for kind, group in became.items()},
                   failed_by_size={size: [sum(sizes[name] == size for name in became["generated"] if name not in right),
                                          sum(sizes[name] == size for name in became["generated"])] for size in sorted(set(sizes.values()))},
                   programs={key: mean(key, files.keys() - items["module"].keys()) for key in ("struct", "names")},
                   inline=mean("inline", files),
                   median_ms=1000 * statistics.median(seconds) if seconds and outputs.kind != "control" else None)
        row["struct"], row["names"] = ({name: value if name in right else 0 for name, value in row[key].items()} for key in ("struct", "names"))
        row["scores"] = totals(row, {kind: dict.fromkeys(group, 1) for kind, group in items.items()},
                               {kind: len(group) for kind, group in items.items()})
        if outputs.label == "Source":
            demand(row["scores"]["struct"] == row["scores"]["names"] == 100, row["struct"] | row["names"])
        rows[outputs.label] = row
        print(f"{outputs.label}: " + " ".join(f"{key}={value:.1f}" for key, value in row["scores"].items()), flush=True)
    uncertainty(rows, {kind: list(group) for kind, group in items.items()}, plan["seed"])
    for row in rows.values():
        del row["struct"], row["names"]  # `files` has them
    save(args.out / "scores.json", dict(
        schema=SCHEMA, scored_utc=time.strftime("%Y-%m-%dT%H:%M:%SZ", time.gmtime()), scripts=scripts(), changed=unfrozen(args.out, plan),
        plan=facts["plan"], items={kind: len(group) for kind, group in items.items()},
        left_out=len(facts["left_out"]), planted=facts["planted"], results=rows))


def score_1(args):
    """Index 1.1 of a plan of the first version."""
    plan = read(args.out / "plan.json")
    facts = checked(args.out, plan)
    controls(args, plan, facts)
    cases = [case for case in plan["cases"] if case["id"] not in facts["left_out"]]
    results = {}
    jobs = {case["id"]: looks(case, together=True).popitem() for case in cases}
    for outputs, outcomes in tools_of(args, plan, dict(jobs.values())):
        outcomes = {name: outcomes[key] for name, (key, _) in jobs.items()}
        if outputs.kind == "control" and outputs.label != "Source":
            continue

        def rate(suite):
            by_program = collections.defaultdict(list)
            for case in cases:
                if case["suite"] == suite:
                    by_program[case.get("program", case["id"])].append(outcomes[case["id"]] == "right")
            return 100 * statistics.mean(statistics.mean(v) for v in by_program.values())

        raw = {suite: rate(suite) for suite in ("run", "strip", "fuzz", "emi")}
        raw["valid"] = 100 * statistics.mean(outputs.rebuilt(case["input"], case) is not None for case in cases)
        evals = {key: 100 * (value / 100) ** RELIABILITY for key, value in raw.items()}
        files = read_files(args, plan, outputs, measure_1, "files1")
        evals["struct"] = 100 * statistics.mean(file["struct"] for file in files.values() if file["struct"] is not None)
        evals["read"] = 100 * statistics.mean(file["read"] for file in files.values())
        evals["names"] = 100 * sum(file["names"][0] for file in files.values()) / sum(file["names"][1] for file in files.values())
        source_of_case = {case["id"]: case["source"] for case in cases if case.get("source")}
        place, hit, got, want = collections.Counter(), 0, 0, 0
        for pair in plan["inline_pairs"]:
            if pair["case"] in source_of_case:
                found = files[source_of_case[pair["case"]]]["found"][place[pair["case"]]]
                place[pair["case"]] += 1
                hit, got, want = hit + min(found, pair["source_calls"]), got + found, want + pair["source_calls"]
        precision, recall = hit / got if got else 0, hit / want if want else 0
        evals["inline"] = 100 * 2 * precision * recall / (precision + recall) if precision + recall else 0.0
        seconds = sorted(r["seconds"] for r in outputs.receipts.values() if r["status"] == "output")
        results[outputs.label] = row = dict(
            label=outputs.label, kind=outputs.kind, evals={key: evals[key] for key, *_ in EVALS}, pass_rates=raw,
            index=statistics.mean(evals.values()), holdout=statistics.mean(evals[k] for k in HOLDOUT),
            pillars={p: statistics.mean(evals[k] for k, _, pillar, _ in EVALS if pillar == p)
                     for p in ("correct", "robust", "readable")},
            speed=dict(median_ms=1000 * statistics.median(seconds) if seconds else None,
                       p90_ms=1000 * seconds[int(0.9 * (len(seconds) - 1))] if seconds else None,
                       total_s=sum(r["seconds"] for r in outputs.receipts.values())),
            statuses=collections.Counter(r["status"] for r in outputs.receipts.values()),
            failures={suite: [c["id"] for c in cases if c["suite"] == suite and outcomes[c["id"]] != "right"]
                      for suite in ("run", "strip", "fuzz", "emi")},
            inline=dict(precision=precision, recall=recall, pairs=len(plan["inline_pairs"])))
        print(f"{outputs.label}: index {row['index']:.1f} " + " ".join(f"{k}={v:.1f}" for k, v in evals.items()), flush=True)
    save(args.out / "scores-1.1.json", dict(
        schema="dix-v1.1", scored_utc=time.strftime("%Y-%m-%dT%H:%M:%SZ", time.gmtime()),
        evals=[dict(key=k, name=n, pillar=p, title=t) for k, n, p, t in EVALS], holdout=HOLDOUT, reliability=RELIABILITY,
        strict=STRICT, cases=collections.Counter(c["suite"] for c in cases), inline_pairs=len(plan["inline_pairs"]),
        readable_files=sum(1 for c in cases if c.get("source")), left_out=facts["left_out"], results=results))


def measure_1(job):
    """What index 1.1 reads from one file; output None: nothing that compiles."""
    ast, source_path, output_path, pairs = job
    source = parse_ast(ast, source_path)
    names = collections.Counter(bindings(source))
    length = len(tokens(canonicalize(source)[0]))
    row = dict(struct=0.0 if length ** 2 <= TOKEN_BUDGET else None, read=0.0, names=[0, sum(names.values())], found=[0] * len(pairs))
    if output_path is None:
        return row
    output, text = parse_ast(ast, output_path), Path(output_path).read_text(encoding="utf-8", errors="replace")
    if row["struct"] is not None and length * len(tokens(canonicalize(output)[0])) <= TOKEN_BUDGET:
        a, b = (tokens(canonicalize(tree, statement_style=True, compound_style=True)[0]) for tree in (source, output))
        row["struct"] = difflib.SequenceMatcher(None, a, b, autojunk=False).ratio()
    row["read"] = readability(shape(output, text), shape(source, Path(source_path).read_text(encoding="utf-8", errors="replace")))
    row["names"][0] = sum((names & collections.Counter(bindings(output))).values())
    owners = functions(output)
    row["found"] = [sum(called(body).count(helper) for body in owners.get(owner, [])) for owner, helper in pairs]
    return row


# ---------------------------------------------------------------- board

def board(args):
    if args.index == "1.1":
        return board_1(args)
    scores = read(args.out / "scores.json")
    rows = sorted(scores["results"].values(), key=lambda r: -r["scores"]["index"])
    keys = [key for key in ("index", "correct", "real", "generated", "struct", "names", "without_generated") if key in rows[0]["scores"]]
    table = [["rank", "decompiler", *(name for key in keys for name in (key, f"{key} low", f"{key} high")),
              *(f"{kind} {outcome}" for kind in ("real", "generated", "module") for outcome in OUTCOMES),
              "programs struct", "programs names", "inline", "ms a file"]]
    number = lambda value: "" if value is None else f"{value:.1f}"
    for row in rows:
        ranks = "-".join(str(rank) for rank in sorted(set(row.get("ranks", []))))
        table.append([ranks, row["label"], *(number(value) for key in keys for value in (row["scores"][key], *row["interval"][key])),
                      *(row["counts"][kind].get(outcome, 0) for kind in ("real", "generated", "module") for outcome in OUTCOMES),
                      *map(number, (*row["programs"].values(), row["inline"], row["median_ms"]))])
    with (args.out / "dix-scores.csv").open("w", encoding="utf-8", newline="") as file:
        csv.writer(file, lineterminator="\n").writerows(table)
    if scores["changed"]:
        print(f"NOT AS FROZEN BEFORE THE SEED: {', '.join(scores['changed'])}")
    print(f"items {scores['items']}, inputs left out {scores['left_out']}")
    for kind, (seen, planted_errors) in scores["planted"].items():
        print(f"of {planted_errors} errors planted in {kind} programs the tests notice {100 * seen / max(1, planted_errors):.0f}%")
    print("failures: " + "/".join(OUTCOMES[:-1]) + "; no gen.: the index without generated programs; programs: Struct and Names there")
    print(f"{'rank':>5} {'decompiler':28} {'index':>17} {'correct':>17} {'real':>15} {'generated':>17} {'struct':>6} {'names':>6} "
          f"{'modules':>8} {'no gen.':>7} {'programs':>10} {'inline':>6} {'ms':>7}")
    for row in rows:
        ranks = "-".join(str(rank) for rank in sorted(set(row.get("ranks", []))))
        ranged = lambda key: f"{row['scores'][key]:5.1f} [{row['interval'][key][0]:4.1f}-{row['interval'][key][1]:5.1f}]"
        failed = lambda kind: "/".join(str(row["counts"][kind].get(outcome, 0)) for outcome in OUTCOMES[:-1])
        half = lambda kind: f"{row['scores'].get(kind, 0):5.1f} {failed(kind)}"
        print(f"{ranks:>5} {row['label']:28} {ranged('index'):>17} {ranged('correct'):>17} {half('real'):>15} {half('generated'):>17} "
              f"{row['scores']['struct']:6.1f} {row['scores']['names']:6.1f} {failed('module'):>8} {row['scores']['without_generated']:7.1f} "
              f"{'/'.join(map(number, row['programs'].values())):>10} {number(row['inline']):>6} {number(row['median_ms']):>7}")


def board_1(args):
    scores = read(args.out / "scores-1.1.json")
    rows = sorted(scores["results"].values(), key=lambda r: -r["index"])
    print(f"{'#':>2} {'Decompiler':24} {'Index':>6} {'Holdout':>8} " + " ".join(f"{e['key']:>7}" for e in scores["evals"])
          + f" {'ms/file':>8}")
    for rank, row in enumerate(rows, 1):
        cells = " ".join(f"{row['evals'][e['key']]:7.1f}" if row["evals"][e["key"]] is not None else "      -"
                         for e in scores["evals"])
        print(f"{rank:2} {row['label']:24} {row['index']:6.1f} {row['holdout']:8.1f} {cells} {row['speed']['median_ms'] or 0:8.1f}")
    target = args.html or (args.out / "board-1.1.html")
    target.write_text(render(scores, rows), encoding="utf-8", newline="\n")
    print(f"board: {target}")
    table = target.with_name("dix-scores-1.1.csv")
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
    parser.add_argument("stage", choices=("freeze", "prepare", "check", "collect", "score", "board"))
    parser.add_argument("--out", type=Path, required=True)
    for name in ("bench", "compiler", "vm", "ast", "labeled"):
        parser.add_argument(f"--{name}", type=Path)
    parser.add_argument("--seed", help="the public half of the seed of the whole round, unknown before `freeze`")
    parser.add_argument("--seed-from", help="where the seed will come from, said before anybody knows it")
    parser.add_argument("--programs", type=int, default=3000, help="generated programs to draw")
    parser.add_argument("--modules", type=int, default=300, help="files to draw from public repositories")
    parser.add_argument("--emi-variants", type=int, default=2)
    parser.add_argument("--emi-operators", type=int, default=8)
    parser.add_argument("--tool", action="append", default=[], metavar='"Name=command {input}"')
    parser.add_argument("--part", action="append", default=[], metavar="Name=path",
                        help="a file or folder that belongs to a tool though its command does not name it")
    parser.add_argument("--timeout", type=float, default=60)
    parser.add_argument("--rpm", type=float, default=55, help="requests a minute to an `http-*` decompiler")
    parser.add_argument("--junk", help="a collected tool to show again with names it does not need")
    parser.add_argument("--index", choices=("2", "1.1"), default="2")
    parser.add_argument("--workers", type=int, default=max(1, (os.cpu_count() or 2) // 2))
    parser.add_argument("--html", type=Path)
    args = parser.parse_args()
    args.out = args.out.resolve()
    for stage, names in (("freeze", ("seed_from", "compiler", "vm", "ast")), ("prepare", ("seed", "bench"))):
        for name in names:
            if args.stage == stage and getattr(args, name) is None:
                parser.error(f"--{name.replace('_', '-')} is required for {stage}")
    for name in ("bench", "compiler", "vm", "ast", "labeled"):
        if getattr(args, name):
            setattr(args, name, getattr(args, name).resolve(strict=True))
    globals()[args.stage](args)


if __name__ == "__main__":
    main()
