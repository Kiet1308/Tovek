#!/usr/bin/env python3
"""Fuzz the decompiler in a mock Roblox.

Any Luau source is a test: it is compiled, decompiled, and both run in
``mock_world``, where every call, store, error and result of the two must
agree. A program needs no output of its own and no known answer, and since a
mutant is compared with its own bytecode, a change may alter what it does.

The operators write the shapes that bugs were found in, where plain programs
and ``emi_fuzz.py`` had found none:

* ``line``: statements of a block on one line. Line info then tells no local
  of the source from a temporary.
* ``hoist``: an expression into a local before its statement.
* ``eager``: ``local m = not f(x)`` and then ``... and m``. Both sides ran.
* ``boolean``: ``E or false``, ``E and true``, ``if E then true else false``.
* ``rotate``: ``a = a[b] b = c c = 3``, copies and a constant in one go.
* ``helper``: statements into a local function, called there and in later
  places with other arguments. Luau -O2 copies it into each.
* ``varargs``: a function called through one that hands its ``...`` on.
* ``handler``: statements into a function handed to a call.
* ``events``: functions that share helpers, some of them handed to a call right
  away: the register of one is that of a local soon after.
* ``dispatch``: the loop of an interpreter, its values in locals that live from
  one turn to the next.
* ``record``: a table with a metatable, methods and fields.
* those of ``emi_fuzz.py``: branches never taken, more ways out, one-pass loops.

A failure is reduced by deleting statements while it still fails, and kept in
``--work`` with the settings that show it. With ``--bytecode`` the inputs are
compiled files instead, compared as they are.
"""
from __future__ import annotations

import argparse
import collections
import concurrent.futures
import hashlib
import json
import os
from pathlib import Path
import random
import shlex
import shutil
import subprocess
import sys
import tempfile
import time

from emi_fuzz import EXPRESSIONS, LAST, LOOPS, contains, free_locals, leaves_loop, line_starts, operate, span
from source_fidelity import parse_ast

DRIVER = Path(__file__).resolve().parent / "mock_world" / "driver.luau"
PROFILES = "2:1,2:1,2:0,2:0,1:1,1:0,0:1,0:0,2:2"
LITERALS = (b"nil", b"false", b"true", b"0", b"1", b"3", b'""', b'"Name"', b"{}")
OPERATORS = ("line", "line", "hoist", "hoist", "eager", "boolean", "rotate", "helper", "helper", "helper",
             "varargs", "handler", "events", "events", "dispatch", "record", "emi")


class Site:
    """A place before a statement: its block, and the locals there."""

    def __init__(self, block, index, names, own, loop, varargs, depth):
        self.block, self.index, self.names, self.own = block, index, names, own
        self.loop, self.varargs, self.depth = loop, varargs, depth

    @property
    def statement(self):
        return self.block["body"][self.index]


def sites(root):
    """Every statement with the locals in scope before it."""
    found = []

    def function(node, names):
        own = [local["name"] for local in node["args"]]
        own += [node["self"]["name"]] if node.get("self") else []
        block(node["body"], names + own, own, False, node.get("vararg", False), 1)

    def value(node, names):
        if isinstance(node, list):
            for item in node:
                value(item, names)
        elif isinstance(node, dict):
            if node.get("type") == "AstExprFunction":
                function(node, names)
            else:
                for item in node.values():
                    value(item, names)

    def block(node, names, own, loop, varargs, depth):
        names, own = list(names), list(own)
        for index, statement in enumerate(node["body"]):
            found.append(Site(node, index, list(names), list(own), loop, varargs, depth))
            kind = statement["type"]
            if kind == "AstStatLocalFunction":
                names.append(statement["name"]["name"])
                own.append(statement["name"]["name"])
            inner = [local["name"] for local in statement.get("vars", ()) if local.get("type") == "AstLocal"]
            inner += [statement["var"]["name"]] if kind == "AstStatFor" else []
            for key, item in statement.items():
                if isinstance(item, dict) and item.get("type") == "AstStatBlock":
                    taken = inner if kind in LOOPS else []
                    block(item, names + taken, own + taken, loop or kind in LOOPS, varargs, depth)
                elif key == "elsebody" and isinstance(item, dict):
                    block({"body": [item], "location": item["location"]}, names, own, loop, varargs, depth)
                else:
                    value(item, names)
            if kind == "AstStatLocal":
                names += inner
                own += inner

    block(root, [], [], False, True, 0)
    return found


def values(statement):
    """Expressions of a statement whose value something takes, outside functions."""
    found = []

    def visit(node):
        if isinstance(node, list):
            for item in node:
                visit(item)
        elif isinstance(node, dict):
            kind = node.get("type")
            if kind in ("AstExprFunction", "AstStatBlock"):
                return
            if kind in EXPRESSIONS:
                found.append(node)
            for key, item in node.items():
                if kind == "AstExprCall" and key == "func":
                    for inner in (item.values() if node.get("self") else (item,)):
                        visit(inner)
                elif not (kind in ("AstStatAssign", "AstStatCompoundAssign") and key in ("vars", "var")):
                    visit(item)

    visit(statement)
    # A call that is a statement gives its value to nothing.
    return [node for node in found if node is not statement.get("expr")]


def plain(node):
    return not contains(node, ("AstExprVarargs", "AstExprFunction"), stop=())


class Mutation:
    """One source with its tree, and the edits an operator makes."""

    def __init__(self, data, tree, rng, count):
        self.data, self.tree, self.rng, self.count = data, tree, rng, count
        self.starts, self.sites = line_starts(data), sites(tree)

    def text(self, node):
        first, last = span(node, self.starts)
        return self.data[first:last]

    def name(self):
        self.count[0] += 1
        return f"mz{self.count[0]}".encode()

    def applied(self, edits):
        """(begin, end, text) edits that do not overlap, applied at once."""
        data = self.data
        for begin, end, text in sorted(edits, key=lambda edit: edit[:2], reverse=True):
            data = data[:begin] + text + data[end:]
        return data

    def run(self, site, longest=3):
        """Some statements from a site on, with their span."""
        body = site.block["body"]
        last = min(len(body), site.index + self.rng.randint(1, longest))
        chosen = body[site.index:last]
        if any(s["type"] in LAST or s["type"].startswith("AstStatLocal") or s["type"].startswith("AstStatType")
               or leaves_loop(s) or contains(s, ("AstExprVarargs", "AstStatReturn")) for s in chosen):
            return None
        return span(chosen[0], self.starts)[0], span(chosen[-1], self.starts)[1]

    def operand(self, site):
        """An expression over locals in scope, taken from anywhere in the program."""
        for _ in range(8):
            donor = self.rng.choice(self.sites)
            found = [node for node in values(donor.statement) if plain(node) and set(free_locals(node)) <= set(site.names)]
            if found:
                return self.text(self.rng.choice(found))
        return None

    def line(self, site):
        body = site.block["body"]
        if len(body) < 2:
            return None
        whole = self.rng.random() < 0.4
        first = 0 if whole else min(site.index, len(body) - 2)
        last = len(body) - 1 if whole else min(len(body) - 1, first + self.rng.randint(1, 4))
        edits = []
        for before, after in zip(body[first:last], body[first + 1:last + 1]):
            begin, end = span(before, self.starts)[1], span(after, self.starts)[0]
            if b"\n" in self.data[begin:end]:
                edits.append((begin, end, b"; "))
        return self.applied(edits) if edits else None

    def hoist(self, site):
        found = [node for node in values(site.statement) if site.varargs or plain(node)]
        if not found or site.statement["type"] == "AstStatRepeat":
            return None
        node, name = self.rng.choice(found), self.name()
        begin, end = span(node, self.starts)
        at = span(site.statement, self.starts)[0]
        gap = self.rng.choice((b"\n", b" "))
        return self.applied([(at, at, b"local " + name + b" = " + self.data[begin:end] + gap), (begin, end, name)])

    def eager(self, site):
        found, operand = [node for node in values(site.statement) if plain(node)], self.operand(site)
        if not found or operand is None or site.statement["type"] == "AstStatRepeat":
            return None
        node, name = self.rng.choice(found), self.name()
        begin, end = span(node, self.starts)
        at = span(site.statement, self.starts)[0]
        before = b"local " + name + b" = " + self.rng.choice((b"not ", b"")) + b"(" + operand + b")"
        word = self.rng.choice((b" and ", b" or "))
        return self.applied([(at, at, before + self.rng.choice((b"\n", b" "))),
                             (begin, end, b"((" + self.data[begin:end] + b")" + word + name + b")")])

    def boolean(self, site):
        found = [node for node in values(site.statement) if plain(node)]
        if not found:
            return None
        begin, end = span(self.rng.choice(found), self.starts)
        value = self.data[begin:end]
        test = value + self.rng.choice((b"", b" == 1", b' == "Name"', b" ~= nil"))
        guard = self.rng.choice(site.names).encode() + b" and " if site.names and self.rng.random() < 0.6 else b""
        form = self.rng.choice((b"(%s or false)", b"(%s and true)", b"(not not (%s))", b"(if %s then true else false)",
                                b"(if %s then false else true)", b"(%s == true)"))
        return self.applied([(begin, end, form % (guard + test))])

    def rotate(self, site):
        names = list(dict.fromkeys(name for name in site.own if name != "self"))
        if len(names) < 2:
            return None
        a, b, c = (self.rng.choice(names).encode() for _ in range(3))
        form = self.rng.choice((b"%(a)s = %(a)s[%(b)s] %(b)s = %(c)s %(c)s = 3", b"%(a)s = %(b)s %(b)s = %(c)s %(c)s = %(a)s",
                                b"%(a)s, %(b)s = %(b)s, %(a)s", b"%(a)s = %(b)s %(b)s = nil", b"%(b)s = %(a)s %(a)s = 1"))
        at = span(site.statement, self.starts)[0]
        return self.applied([(at, at, form % {b"a": a, b"b": b, b"c": c} + b"\n")])

    def helper(self, site):
        ran = self.run(site)
        if ran is None:
            return None
        begin, end = ran
        body, name = self.data[begin:end], self.name()
        found = [node for node in values({"type": "", "all": site.block["body"][site.index:]})
                 if plain(node) and span(node, self.starts)[1] <= end]
        parameters, arguments, edits = [], [], []
        for node in self.rng.sample(found, min(len(found), self.rng.randint(0, 2))):
            first, last = span(node, self.starts)
            if any(first < b and a < last for a, b, _ in edits) or set(free_locals(node)) - set(site.names):
                continue
            parameters.append(self.name())
            arguments.append(self.data[first:last])
            edits.append((first, last, parameters[-1]))
        for first, last, text in sorted(edits, reverse=True):
            body = body[:first - begin] + text + body[last - begin:]
        give = self.rng.choice((b"", b"", b"\nreturn " + (parameters[0] if parameters else b"1")))
        define = b"local function " + name + b"(" + b", ".join(parameters) + b")\n" + body + give + b"\nend\n"
        changes = [(begin, end, define + name + b"(" + b", ".join(arguments) + b")")]
        last = span(site.block["body"][-1], self.starts)[1]
        later = [other for other in self.sites if end < span(other.statement, self.starts)[0] < last]
        for other in self.rng.sample(later, min(len(later), self.rng.randint(1, 3))):
            given = [self.rng.choice((given, self.rng.choice(LITERALS), self.rng.choice(LITERALS),
                                      self.rng.choice(other.names or ["nil"]).encode())) for given in arguments]
            if given and self.rng.random() < 0.2:
                given.pop()
            at = span(other.statement, self.starts)[0]
            call = name + b"(" + b", ".join(given) + b")"
            form = self.rng.choice((b"%s\n", b"%s; ", b"local _ = %s\n", b"if %s then print(1) end\n"))
            changes.append((at, at, form % call))
        return self.applied(changes)

    def varargs(self, site):
        operand = self.operand(site)
        if operand is None:
            return None
        inner, outer, parameter = self.name(), self.name(), self.name()
        body = self.rng.choice((
            b'if type(%(p)s) ~= "string" then error("bad") end return function(x) return %(v)s, %(p)s, x end',
            b"if not %(p)s then return %(v)s end return %(p)s", b"print(%(p)s) return %(p)s, %(v)s",
            b"local first = %(p)s.Name return first or %(v)s")) % {b"p": parameter, b"v": operand}
        use = self.rng.choice((b"return %s(...)", b"local a = %s(...) print(a, ...) return a", b"print(1) return %s(...)",
                               b"return (%s(...))", b"return %s((...))", b"return %s(select(2, ...))")) % inner
        given = self.rng.choice((b'"Name", 1', b"game", b"", operand))
        text = (b"local function " + inner + b"(" + parameter + b")\n" + body + b"\nend\nlocal function " + outer
                + b"(...)\n" + use + b"\nend\nprint(" + outer + b"(" + given + b"), " + outer + b")\n")
        at = span(site.statement, self.starts)[0]
        return self.applied([(at, at, text)])

    def handler(self, site):
        ran = self.run(site, 4)
        if ran is None:
            return None
        begin, end = ran
        head = self.rng.choice((b"game.Changed:Connect(function(%s)\n", b"task.spawn(function(%s)\n", b"pcall(function(%s)\n"))
        return self.applied([(begin, end, head % self.name() + self.data[begin:end] + b"\nend)")])

    def before(self, site, text):
        at = span(site.statement, self.starts)[0]
        return self.applied([(at, at, text + b"\n")])

    def events(self, site):
        pick, helpers, lines = self.rng.choice, [], [b"local mzOn, mzA, mzB = false, game.A, game.B"]
        effects = (b"mzOn = %(p)s", b'mzA.Text = %(p)s and "Wait" or mzB.Name', b"mzA.Visible = %(p)s", b"mzB.Visible = false",
                   b"mzB.Color = %(p)s and mzA.Off or mzA.On", b"mzA:Play()", b'print(%(p)s)', b"if %(p)s then mzB:Stop() end")
        for _ in range(self.rng.randint(3, 7)):
            calls = b" ".join(pick(helpers) + b"(" + pick((b"", b"", *LITERALS, b"mzOn")) + b")"
                              for _ in range(self.rng.randint(1, 3))) if helpers else b"mzB:Start()"
            form = self.rng.random()
            if form < 0.4:
                name, parameter = self.name(), self.name()
                body = b"\n".join(self.rng.sample(effects, self.rng.randint(1, 3))) % {b"p": parameter}
                lines.append(b"local function " + name + b"(" + pick((parameter, parameter, b"")) + b")\n" + body + b"\nend")
                helpers.append(name)
            elif form < 0.85:
                value = self.name()
                last = pick((b"", b"", b"\nif " + value + b" then print(" + value + b") end", b"\nmzB.Count = 1"))
                first = pick((b"", b"", b"if mzOn then return end\n"))
                lines.append(b"mzA.%s:Connect(function(%s)\n" % (pick((b"Changed", b"Touched")), value) + first + calls + last + b"\nend)")
            else:
                lines.append(b"local %s, %s = mzA.Title, mzB.Frame" % (self.name(), self.name()))
        return self.before(site, b"\n".join(lines) + b"\nprint(mzOn, mzA, mzB)")

    def dispatch(self, site):
        names = [self.name() for _ in range(self.rng.randint(3, 5))]
        pick, (code, at, op) = self.rng.choice, (self.name(), self.name(), self.name())

        def arm():
            parts = []
            for _ in range(self.rng.randint(1, 4)):
                a, b, c = self.rng.sample(names, 3)
                parts.append(pick((a + b" = " + a + b"[" + b + b"] " + b + b" = " + c + b" " + c + b" = " + pick((b"3", b"nil", b"2")),
                                   a + b" = " + b, a + b" = " + b, a + b" = " + a + b"[" + b + b"]", a + b" = " + pick((b"3", b"1", b"nil")),
                                   a + b" = game[" + at + b"]", a + b"[" + b + b"] = " + c, a + b" = " + b + b"[" + c + b"]")))
            return b" ".join(parts)

        def tree(low, high):
            if low == high:
                return arm()
            middle = (low + high) // 2
            return (b"if " + op + b" <= %d then " % middle + tree(low, middle) + b" else " + tree(middle + 1, high) + b" end")

        arms = self.rng.randint(3, 9)
        order = b", ".join(b"%d" % self.rng.randrange(arms) for _ in range(12))
        head = b" ".join(b"local " + name + b" = " + pick((b"nil", b"nil", b"game", b"1")) for name in names)
        return self.before(site, b"pcall(function() local " + code + b" = { " + order + b" } " + head + b" for " + at + b" = 1, 12 do local " + op
                           + b" = " + code + b"[" + at + b"] " + tree(0, arms - 1) + b" end print(" + b", ".join(names) + b") end)")

    def record(self, site):
        pick, name, operand = self.rng.choice, self.name(), self.operand(site) or b"1"
        parts = [b"setmetatable(%s, { __index = game.Base })" % name, b"setmetatable(%s, game.Meta)" % name,
                 b"function %s:Update(x) return x, self end" % name, b"function %s.new(x) return setmetatable({ x = x }, { __index = %s }) end" % (name, name),
                 name + b".Value = " + operand, name + b".Other = { " + operand + b", a = " + operand + b" }", b"print(%s)" % name]
        body = self.rng.sample(parts, self.rng.randint(1, len(parts)))
        return self.before(site, b"local " + name + b" = " + pick((b"{}", b"{}", b"{ a = 1 }")) + b"\n" + b"\n".join(body) + b"\nprint(" + name + b")")

    def emi(self, _site):
        result = operate(self.data, self.tree, self.rng, self.count)
        return result and result[0]


def mutants(source, ast, rng, operators, *, attempts=60):
    """`source` after each of up to `operators` changes: [(text, operator)]."""
    steps, data, count = [], source, [0]
    with tempfile.TemporaryDirectory(prefix="mock_fuzz_") as temporary:
        path = Path(temporary) / "mutant.luau"

        def parsed(text):
            path.write_bytes(text)
            try:
                return parse_ast(ast, path)
            except (ValueError, OSError, RecursionError, subprocess.SubprocessError):
                return None

        tree = parsed(data)
        for _ in range(attempts):
            if tree is None or len(steps) >= operators:
                break
            mutation, operator = Mutation(data, tree, rng, count), rng.choice(OPERATORS)
            if not mutation.sites:
                break
            candidate = getattr(mutation, operator)(rng.choice(mutation.sites))
            if candidate is None or (changed := parsed(candidate)) is None:
                continue
            data, tree = candidate, changed
            steps.append((data, operator))
    return steps


class Checker:
    """Compiles, decompiles and compares one source in a directory of its own."""

    def __init__(self, args):
        self.args, self.tools = args, [shlex.split(tool, posix=os.name != "nt") for tool in args.tool]
        self.seeds = args.mock_seeds.split(",")

    def command(self, *command, **options):
        return subprocess.run([str(part) for part in command], capture_output=True, timeout=self.args.timeout, **options)

    def bytecode(self, chunk, directory, key=1, level="1", tool=0):
        """(kind, details) of a failure, or (None, agreed events)."""
        output = directory / "output.luau"
        tool = [part.replace("{input}", str(chunk)).strip('"') for part in self.tools[tool]]
        ran = self.command(*tool, env={**os.environ, "RAYON_NUM_THREADS": "1"})
        if ran.returncode:
            return "decompiler", ran.stderr.decode("utf-8", "replace")[-2000:]
        output.write_bytes(ran.stdout)
        return self.compared(chunk, output, key, level)

    def compared(self, chunk, output, key=1, level="1"):
        """What a run of `output` compiled at `level` does beside `chunk`."""
        ran = self.command(self.args.mock, "--key", key, "--level", level, chunk, output, DRIVER, *self.seeds)
        report = ran.stdout.decode("utf-8", "replace").replace("\r", "")
        if ran.returncode:
            return "mock", f"exit {ran.returncode}\n{report[-1000:]}"
        for kind in ("COMPILE", "DIFF"):
            at = report.find(kind)
            if at == 0 or at > 0 and report[at - 1] == "\n":
                return kind.lower(), report[at:at + 4000]
        return None, sum(int(line.split()[2]) for line in report.split("\n") if line.startswith("OK"))

    def source(self, text, profile, directory, tool=0):
        path, chunk = directory / "source.luau", directory / "source.luaubc"
        path.write_bytes(text)
        level, debug = profile.split(":")
        ran = self.command(self.args.compiler, "--binary", f"-O{level}", f"-g{debug}", "--vector-lib=Vector3",
                           "--vector-ctor=new", "--vector-type=Vector3", path)
        if ran.returncode or not ran.stdout or ran.stdout[0] == 0:
            return "unusable", ""
        chunk.write_bytes(ran.stdout)
        kind, details = self.bytecode(chunk, directory, level=level, tool=tool)
        if kind is None and level == "2":
            # An executor compiles the output at -O1, where Luau inlines nothing:
            # it has to do the same there, unless the source itself does not.
            plain, found = self.compared(chunk, directory / "output.luau", level="1")
            if plain and self.compared(chunk, path, level="1")[0] is None:
                return plain, found
        return kind, details


def reduced(checker, text, profile, kind, directory, budget, tool):
    """The text without every statement that a failure of this kind does not need."""
    size = 0
    while budget > 0 and size != len(text):
        size = len(text)
        path = directory / "tree.luau"
        path.write_bytes(text)
        try:
            tree = parse_ast(checker.args.ast, path)
        except (ValueError, OSError, RecursionError, subprocess.SubprocessError):
            break
        starts, cuts = line_starts(text), []
        for site in sites(tree):
            begin, end = span(site.statement, starts)
            cuts.append((begin, end, b""))
            body = site.statement.get("body") or site.statement.get("thenbody")
            if isinstance(body, dict) and body.get("body"):
                cuts.append((begin, end, text[span(body["body"][0], starts)[0]:span(body["body"][-1], starts)[1]]))
        cuts.sort(key=lambda cut: cut[0] - cut[1] + len(cut[2]))
        shift = []  # (begin, end) already gone, in the offsets of this round
        current = text
        for begin, end, put in cuts:
            if budget <= 0:
                break
            if any(a <= begin and end <= b or begin < b and a < end for a, b, _ in shift):
                continue
            moved = sum(len(p) - (b - a) for a, b, p in shift if b <= begin)
            candidate = current[:begin + moved] + put + current[end + moved:]
            budget -= 1
            try:
                if checker.source(candidate, profile, directory, tool)[0] == kind:
                    current = candidate
                    shift.append((begin, end, put))
            except subprocess.TimeoutExpired:
                pass
        text = current
    return b"\n".join(line for line in text.split(b"\n") if line.strip()) + b"\n"


def fuzz(checker, programs, seed):
    args, rng = checker.args, random.Random(f"mock:{seed}")
    path = rng.choice(programs)
    result = {"seed": seed, "program": str(path), "kind": None, "events": 0}
    directory = Path(tempfile.mkdtemp(prefix=f"case{seed}_", dir=args.work))
    try:
        steps = mutants(path.read_bytes(), args.ast, rng, rng.randint(1, args.operators))
        if not steps:
            return result | {"kind": "unusable"}
        profile, tool = rng.choice(args.profiles.split(",")), rng.randrange(len(args.tool))
        kind, details = checker.source(steps[-1][0], profile, directory, tool)
        if kind in (None, "unusable"):
            return result | {"kind": kind, "events": details or 0}
        result |= {"kind": kind, "profile": profile, "tool": args.tool[tool], "operators": [step[1] for step in steps]}
        for text, _ in steps:  # the first step that fails
            if checker.source(text, profile, directory, tool)[0] == kind:
                break
        small = reduced(checker, text, profile, kind, directory, args.reduce, tool)
        result["details"] = checker.source(small, profile, directory, tool)[1] or details
        digest = hashlib.sha1(small).hexdigest()[:10]
        failures = args.work / "failures"
        (failures / f"{seed}-{digest}.luau").write_bytes(small)
        (failures / f"{seed}-{digest}.full.luau").write_bytes(text)
        shutil.copyfile(directory / "output.luau", failures / f"{seed}-{digest}.output.luau")
        result["reduced"] = small.decode("utf-8", "replace")
        return result
    except subprocess.TimeoutExpired as error:
        return result | {"kind": "timeout", "details": str(error)[:300]}
    finally:
        shutil.rmtree(directory, ignore_errors=True)


def compare(checker, path):
    result = {"program": str(path), "kind": None, "events": 0}
    with tempfile.TemporaryDirectory(dir=checker.args.work) as temporary:
        try:
            kind, details = checker.bytecode(path, Path(temporary), checker.args.key)
        except subprocess.TimeoutExpired as error:
            return result | {"kind": "timeout", "details": str(error)[:300]}
    return result | ({"kind": kind, "details": details} if kind else {"events": details})


def main():
    parser = argparse.ArgumentParser(description=__doc__.split("\n")[0])
    parser.add_argument("--tool", required=True, action="append",
                        help="decompiler command; {input} stands for the bytecode, stdout is the source. Given again, each case draws one")
    parser.add_argument("--mock", type=Path, required=True, help="the mock-world program")
    parser.add_argument("--compiler", type=Path, help="luau-compile")
    parser.add_argument("--ast", type=Path, help="luau-ast")
    parser.add_argument("--source", type=Path, nargs="*", default=[], help="Luau files or directories to change")
    parser.add_argument("--bytecode", type=Path, help="compare every .luac and .luaubc below this directory instead")
    parser.add_argument("--key", type=int, default=1, help="opcode key of --bytecode files (Roblox: 203)")
    parser.add_argument("--seed-start", type=int, default=1)
    parser.add_argument("--seeds", type=int, default=1000)
    parser.add_argument("--operators", type=int, default=6, help="most operators in a mutant")
    parser.add_argument("--profiles", default=PROFILES, help="opt:debug profiles drawn from")
    parser.add_argument("--mock-seeds", default="0,1,2", help="seeds of the mock world")
    parser.add_argument("--max-bytes", type=int, default=24_000, help="leave larger sources out")
    parser.add_argument("--reduce", type=int, default=300, help="most runs spent on reducing one failure")
    parser.add_argument("--workers", type=int, default=max(1, (os.cpu_count() or 2) * 3 // 4))
    parser.add_argument("--timeout", type=float, default=60)
    parser.add_argument("--work", type=Path, required=True)
    parser.add_argument("--report", type=Path, required=True)
    args = parser.parse_args()
    (args.work / "failures").mkdir(parents=True, exist_ok=True)
    checker, began = Checker(args), time.time()
    if args.bytecode:
        jobs = sorted(path for path in args.bytecode.rglob("*") if path.suffix in (".luac", ".luaubc"))
        work = lambda path: compare(checker, path)
    else:
        if not (args.compiler and args.ast and args.source):
            parser.error("--compiler, --ast and --source are needed unless --bytecode is given")
        files = [file for path in args.source for file in (sorted(path.rglob("*.luau")) if path.is_dir() else [path])]
        programs = [path for path in files if 0 < path.stat().st_size <= args.max_bytes]
        jobs = range(args.seed_start, args.seed_start + args.seeds)
        work = lambda seed: fuzz(checker, programs, seed)
    counts, failures, events = collections.Counter(), [], 0
    with concurrent.futures.ThreadPoolExecutor(args.workers) as pool:
        for result in pool.map(work, jobs):
            counts[result["kind"] or "agreed"] += 1
            events += result["events"]
            if result["kind"] not in (None, "unusable", "timeout"):
                failures.append(result)
                print(f"{result['kind']}: {result.get('seed', '')} {result.get('profile', '')} {result['program']}", flush=True)
    args.report.write_text(json.dumps({"counts": counts, "events": events, "failures": failures}, indent=1), encoding="utf-8")
    print(f"{len(jobs)} cases in {time.time() - began:.0f} s: {dict(counts)}, {events} events agreed")
    return 1 if failures else 0


if __name__ == "__main__":
    sys.exit(main())
