#!/usr/bin/env python3
"""Programs nobody wrote, decompiled and run beside their bytecode.

A seed is a program, always the same one. There are three kinds: features that
meet each other (state machines, chains of calls on results, tables of every sort
of entry, closures, coroutines, metamethods, libraries), a few variables that are
stored into again and again, and small functions that Luau -O2 copies to where
they are called. A seed takes some features as its subject and leaves others out,
so that the rest meet more often. Values are typed and real: NaN, -0, integer
division, buffers, vectors and error objects all run. `--crowded` draws another
sort: functions with almost too many registers or variables for Luau.

`program_fuzz/runner.cpp` does the work in batches: it compiles all programs of a
run, and runs bytecode and output with the real libraries, at the level of the
input and at some others. It compares every value the program logs, what it
returns and what it raises. A failure is reduced on the tree of the program and
kept in `WORK/failures`.

    cmake -S scripts/program_fuzz -B build/program-fuzz -DLUAU_SOURCE_DIR=/path/to/luau
    cmake --build build/program-fuzz --target program-fuzz
    python scripts/program_fuzz.py --lifter target/release/luau-lifter \\
        --runner build/program-fuzz/program-fuzz --start 1000 --seeds 2000 --work /tmp/fuzz
"""
from __future__ import annotations

import argparse
import base64
import collections
import concurrent.futures
import os
from pathlib import Path
import random
import shutil
import subprocess
import sys
import time

sys.setrecursionlimit(20000)
HERE = Path(__file__).resolve().parent


class Node:
    """A statement or an expression: texts, nodes, and lists of statements."""

    __slots__ = ("sort", "parts")

    def __init__(self, sort, *parts):
        self.sort, self.parts = sort, list(parts)


def render(node):
    """The text of a tree."""
    out = []
    stack = [node]
    while stack:
        part = stack.pop()
        if isinstance(part, str):
            out.append(part)
        else:
            stack.extend(reversed(part.parts if isinstance(part, Node) else part))
    return "".join(out)


class Checker:
    def __init__(self, args):
        self.args, self.seeds = args, args.mock_seeds.split(",")

    def run(self, *command):
        return subprocess.run([str(part) for part in command], capture_output=True, timeout=self.args.timeout)

    def mock(self, chunk, source, level):
        ran = self.run(self.args.mock, "--level", level, chunk, source, HERE / "mock_world" / "driver.luau", *self.seeds)
        report = ran.stdout.decode("utf-8", "replace").replace("\r", "")
        if ran.returncode:
            return "crash", f"{ran.returncode}\n{report[-1000:]}"
        for kind in ("COMPILE", "DIFF"):
            if report.startswith(kind) or "\n" + kind in report:
                return kind.lower(), report[:6000]
        return None, report

    def check(self, text, profile, directory):
        """(kind of failure or None, what the mock world says)."""
        directory.mkdir(parents=True, exist_ok=True)
        source, chunk, output = directory / "source.luau", directory / "source.luaubc", directory / "output.luau"
        source.write_text(text, encoding="utf-8", newline="\n")
        ran = self.run(self.args.compiler, "--binary", f"-O{profile[0]}", f"-g{profile[1]}", source)
        if ran.returncode or not ran.stdout or ran.stdout[0] == 0:
            return "unusable", (ran.stdout + ran.stderr).decode("utf-8", "replace")[:300]
        chunk.write_bytes(ran.stdout)
        ran = self.run(self.args.lifter, chunk)
        if ran.returncode:
            said = ran.stderr.decode("utf-8", "replace")[-2000:]
            return "panicked" if "panicked" in said else "open list" if OPEN_LIST in said else "refused", said
        output.write_bytes(ran.stdout)
        kind, report = self.mock(chunk, output, profile[2])
        if kind and self.mock(chunk, source, profile[2])[0] is None:
            return kind, f"-O{profile[2]}\n{report}"
        return None, report


def nodes(node):
    """Every node with the list it is in and its place there, outer ones first."""
    stack = [node]
    while stack:
        parts = stack.pop()
        parts = parts.parts if isinstance(parts, Node) else parts
        for at, part in enumerate(parts):
            if isinstance(part, Node):
                yield parts, at
                stack.append(part)
            elif isinstance(part, list):
                stack.append(part)


def smaller(part):
    """What can stand for a node, smallest first."""
    if part.sort == "s":
        yield []
        for inner in part.parts:
            if isinstance(inner, list):
                yield inner
    else:
        for text in ("nil", "1", "true", "a"):
            if part.parts != [text] and not (len(part.parts) == 1 and isinstance(part.parts[0], str)):
                yield [Node("e", text)]
        for inner in part.parts:
            if isinstance(inner, Node) and inner.sort == "e":
                yield [inner]



NAMES = ["a", "b", "c", "x", "y", "i", "v", "k", "item", "count", "list", "result", "self", "state", "_", "t", "n"]
FEATURES = """capture continue repeat many vararg method meta coroutine error interpolate compound choice generic shadow numeric
special long table machine deep locals constants keys shared buffer vector bits pack library small class recursion
leave text dead order""".split()
STRINGS = ['"a"', '"b"', '""', '"x y"', '"1"', '"\\n"', '"0x10"', '"end"', '"\\0z"', '"\\200\\201"', '"it\'s \\"q\\""', '"\\\\"',
    "'{'", '"%d"', '"nil"', '"\\u{20ac}"', '"a.b"', '"]]"']
KEYS = ["a", "b", "c", "d", "Name", "value", "n"]
ODD = ['"end"', '"x y"', '""', '"1"', '"a-b"', '"\\n"', '"nil"', '"\\200"', "1", "2", "3", "0", "-1", "1.5", "true", "2^53",
    "1e300", "-0.5", "vector.create(1, 2, 3)"]
SPECIAL = ["0/0", "1/0", "-1/0", "-0", "0", "2^53", "-2^53", "2^31", "1e308", "5e-324", "0.1", "-7", "7.5", "4294967295",
    "-2147483648", "1e15", "123456789012", "1/3", "math.huge", "-math.huge", "math.pi"]


def e(*parts):
    return Node("e", *parts)


def s(*parts):
    return Node("s", *parts)


def commas(parts, between=", "):
    out = []
    for part in parts:
        out += [between, part]
    return out[1:]


class Function:
    def __init__(self, varargs, outer=None):
        self.varargs, self.outer, self.loops, self.locals, self.coroutine = varargs, outer, 0, 0, False


class Maker:
    def __init__(self, seed):
        self.rng = rng = random.Random(f"feature:{seed}")
        self.subject = set(rng.sample(FEATURES, rng.choice([1, 2, 2, 3, 3, 4])))
        self.off = {name for name in FEATURES if name not in self.subject and rng.random() < 0.35}
        self.left = rng.choice([4, 8, 12, 20, 30, 45, 60])
        self.deep = 4 if "deep" in self.subject else rng.choice([1, 2, 2, 3])
        self.fresh, self.used = 0, collections.Counter()
        self.scopes, self.function = [{}], Function(True)
        self.traced = rng.choice([0.05, 0.15, 0.4])
        self.wide, self.most = 1, rng.choice([5, 8, 12, 25])

    # which features

    def on(self, name, chance=0.3):
        if name in self.off:
            return False
        if self.rng.random() < (min(1, chance * 3) if name in self.subject else chance):
            self.used[name] += 1
            return True
        return False

    def pick(self, *choices):
        """One of (weight, feature or None, maker); subjects count six times, what is off never."""
        rows = [(w * (6 if f in self.subject else 1), f, m) for w, f, m in choices if f not in self.off]
        at = self.rng.random() * sum(row[0] for row in rows)
        for weight, feature, make in rows:
            at -= weight
            if at <= 0:
                break
        if feature:
            self.used[feature] += 1
        return make

    # variables: name -> (kind, function)

    def name(self):
        if self.on("shadow", 0.3):
            return self.rng.choice(NAMES)
        self.fresh += 1
        return self.rng.choice(NAMES[:10]) + str(self.fresh)

    def declare(self, name, kind, extra=None):
        self.function.locals += 1
        self.scopes[-1][name] = (kind, self.function, extra)

    def visible(self, kind=None, own=False):
        seen = {}
        for scope in self.scopes:
            seen.update(scope)
        return [n for n, (k, f, _) in seen.items() if (kind is None or k == kind) and (not own or f is self.function)]

    def about(self, name):
        for scope in reversed(self.scopes):
            if name in scope:
                return scope[name]

    def variable(self, kind):
        found = self.visible(kind)
        if not found:
            return None
        if self.on("shared", 0.15):
            outer = [n for n in found if self.about(n)[1] is not self.function]
            if outer:
                return self.rng.choice(outer)
        return self.rng.choice(found[-3:] if self.rng.random() < 0.6 else found)

    # expressions

    def ex(self, kind, depth=None):
        rng = self.rng
        depth = self.deep if depth is None else depth
        name = self.variable(kind)
        if name and rng.random() < (0.75 if depth <= 0 else 0.35):
            return e(name)
        if depth <= 0:
            return self.literal(kind)
        if self.rng.random() < self.traced:
            return e("T(", self.ex(kind, depth - 1), ")")
        if self.on("choice", 0.08):
            return self.choice(kind, depth - 1)
        if self.on("long", 0.02):
            return self.long(kind, depth - 1)
        return getattr(self, "make_" + kind)(depth - 1)

    def prefix(self, kind):
        """A value that a field, an index or a method can follow."""
        node = self.ex(kind, 0)
        return node if node.parts[0].isidentifier() or node.parts[0] in ("T(", "New(2)") else e("(", node, ")")

    def literal(self, kind):
        rng = self.rng
        if kind == "num":
            if self.on("special", 0.1):
                return e("(" + rng.choice(SPECIAL) + ")")
            return e(rng.choice(["0", "1", "2", "3", "(-1)", "0.5", "10", "7", "255", "100"]))
        if kind == "str":
            return e(rng.choice(STRINGS if self.on("text", 0.3) else STRINGS[:4]))
        if kind == "bool":
            return e(rng.choice(["true", "false"]))
        if kind == "any":
            return self.literal(rng.choice(["num", "str", "bool", "nil"]))
        return e({"arr": "{1, 2, 3}", "rec": "{a = 1, b = 2, c = 3}", "obj": "New(2)", "fn": "T", "nil": "nil",
            "buf": "buffer.create(16)",
                  "vec": "vector.create(1, 2, 3)"}[kind])

    def choice(self, kind, depth):
        rng, draw = self.rng, self.rng.random()
        if draw < 0.4:
            parts = ["(if ", self.condition(depth), " then ", self.ex(kind, depth)]
            while rng.random() < 0.3:
                parts += [" elseif ", self.condition(depth), " then ", self.ex(kind, depth)]
            return e(*parts, " else ", self.ex(kind, depth), ")")
        if draw < 0.7:
            return e("(", self.condition(depth), " and ", self.ex(kind, depth), " or ", self.ex(kind, depth), ")")
        return e("(", self.ex(kind, depth), " or ", self.ex(kind, depth), ")") if rng.random() < 0.6 else e(
            "(", self.condition(depth), " and ", self.ex(kind, depth),
                ")" + (" or " + {"num": "1", "str": '"s"'}[kind] if kind in ("num", "str") else "")) if kind in (
            "bool", "any") else e("(", self.condition(depth), " and ", self.ex(kind, depth), " or ", self.literal(kind), ")")

    def long(self, kind, depth):
        """A chain of `and` and `or` over calls."""
        rng = self.rng
        parts = [self.condition(min(depth, 1))]
        for _ in range(rng.randint(3, 12)):
            parts += [rng.choice([" and ", " or "]), "T(" if rng.random() < 0.4 else "(",
                self.ex(rng.choice(["bool", "any", kind]), min(depth, 1)), ")"]
        return e("(", *parts, ")") if kind in ("any", "bool") else e("(", *parts, " and ", self.ex(kind, 0), " or ",
            self.ex(kind, 0), ")")

    def condition(self, depth):
        return self.ex("any" if self.rng.random() < 0.3 else "bool", depth)

    def make_num(self, d):
        x = self.ex
        rng = self.rng
        return self.pick(
            (6, None, lambda: e("(", x("num", d), rng.choice([" + ", " - ", " * ", " + ", " - ", " / ", " % ", " // "]),
                x("num", d), ")")),
            (1, "special", lambda: e("(", x("num", d), rng.choice([" % ", " // ", " ^ ", " / "]), x("num", d), ")")),
            (0.7, None, lambda: e("(-", x("num", d), ")")),
            (1, None, lambda: e("#", x(rng.choice(["arr", "str"]), 0))),
            (1.5, "bits", lambda: self.bits(d)),
            (2, "library", lambda: self.math(d)),
            (1, "vararg", lambda: e('select("#", ', self.open(d), ")")),
            (1, None, lambda: e("(", self.prefix("arr"), "[", x("num", d), "] or ", x("num", 0), ")")),
            (1.5, None, lambda: e("Num(", self.prefix("rec"), "." + rng.choice(KEYS[:3]), ")")),
            (1, "buffer", lambda: e(rng.choice(["buffer.readu8", "buffer.readi16", "buffer.readf64", "buffer.readi32"]), "(",
                x("buf", 0), ", ", rng.choice(["0", "1", "4", "8"]), ")")),
            (1, "vector", lambda: e(self.prefix("vec"), "." + rng.choice("xyz"))),
            (0.7, "vector", lambda: e(rng.choice(["vector.dot", "vector.angle"]), "(", x("vec", d), ", ", x("vec", d), ")")),
            (1, "text", lambda: e(rng.choice(["(string.byte(", "(tonumber("]), x("str", d), ") or 0)")),
            (0.8, "pack", lambda: e('(string.unpack("', rng.choice(["<i4", ">I2", "<d", "b"]), '", string.pack("<i4d", ',
                x("num", 0), " // 1 % 1000, ", x("num", 0), ")))")),
            (1.5, "method", lambda: e("(", self.chain(d), ":get())")),
            (2, None, lambda: e("Num(", self.call(d), ")")),
            (0.5, None, lambda: e("Cnt()")),
        )()

    def bits(self, d):
        x, rng = self.ex, self.rng
        name, count = rng.choice([("band", 2), ("bor", 2), ("bxor", 3), ("bnot", 1), ("lshift", 2), ("rshift", 2),
            ("arshift", 2), ("lrotate", 2), ("countlz", 1), ("extract", 0),
                                  ("replace", -1), ("byteswap", 1), ("band", 3), ("btest", -2)])
        if name == "extract":
            return e("bit32.extract(", x("num", d), rng.choice([", 3)", ", 0, 8)", ", 4, 4)"]))
        if name == "replace":
            return e("bit32.replace(", x("num", d), ", ", x("num", d), rng.choice([", 3)", ", 8, 8)"]))
        if name == "btest":
            return e("(if bit32.btest(", x("num", d), ", ", x("num", d), ") then 1 else 0)")
        return e(f"bit32.{name}(", *commas([x("num", d) for _ in range(count)]), ")")

    def math(self, d):
        x = self.ex
        name, count = self.rng.choice([("max", 2), ("max", 3), ("min", 2), ("floor", 1), ("ceil", 1), ("abs", 1), ("clamp", -3),
            ("sign", 1), ("round", 1), ("fmod", 2), ("sqrt", 1), ("modf", 1),
                                       ("lerp", 3), ("ldexp", -1), ("frexp", 1), ("pow", 2), ("min", 4)])
        if name == "clamp":
            return e("math.clamp(", x("num", d), ", ", x("num", 0), ", 1/0)")
        if name == "ldexp":
            return e("math.ldexp(", x("num", d), ", 3)")
        node = e(f"math.{name}(", *commas([x("num", d) for _ in range(count)]), ")")
        return e("(", node, ")") if name in ("modf", "frexp") else node

    def make_str(self, d):
        x, rng = self.ex, self.rng
        return self.pick(
            (3, None, lambda: e("(", *commas([e("tostring(", x("any", 0),
                ")") if rng.random() < 0.2 else x(rng.choice(["str", "num"]), d) for _ in range(rng.randint(1, 5))] + [x("str",
                    0)], " .. "), ")")),
            (2.5, "interpolate", lambda: self.interpolated(d)),
            (1, None, lambda: e("tostring(", x(rng.choice(["num", "bool", "any"]), d), ")")),
            (1, None, lambda: e("type(", x("any", d), ")")),
            (1.5, "text", lambda: e("(", x("str", d),
                rng.choice(["):upper()", "):rep(2)", "):sub(2)", "):sub(-2, -1)", "):reverse()", '):format(1)']))),
            (1, "text", lambda: e('(string.gsub(', x("str", d), ', ', rng.choice(['"%a"', '"."', '"x*"']), ", ", x("str", 0),
                "))")),
            (1, "library", lambda: e('string.format("', rng.choice(["%s|%s", "%q-%s", "%5s%-4s", "%s%%%s"]), '", ', x("str", d),
                ", ", x("str", d), ")")),
            (0.6, "library", lambda: e('string.format("', rng.choice(["%d", "%x", "%.3f", "%g", "%5.1f", "%e"]), '", ', "Num(",
                x("num", d), ") // 1)")),
            (0.8, "library", lambda: e("table.concat(", x("arr", d), ", ", x("str", 0), ")")),
            (0.6, "meta", lambda: e("(", x("obj", d), " .. ", x("num", d), ")")),
        )()

    def interpolated(self, d):
        rng, parts = self.rng, ["`"]
        for _ in range(rng.randint(1, 4)):
            parts += [rng.choice(["", " ", "n=", "\\{", "%", "'", "\\n", "%s"]), "{ ",
                self.ex(rng.choice(["num", "str", "bool", "any"]), d), "}"]
        return e(*parts, rng.choice(["", ".", "\\`"]), "`")

    def make_bool(self, d):
        x, rng = self.ex, self.rng
        return self.pick(
            (3, None, lambda: e("(", x("num", d), rng.choice([" < ", " <= ", " > ", " >= ", " == ", " ~= "]), x("num", d), ")")),
            (1.5, None, lambda: e("(", x("any", d), rng.choice([" == ", " ~= "]), x("any", d), ")")),
            (1.5, None, lambda: e("(not ", self.condition(d), ")")),
            (3, None, lambda: e("(", self.condition(d), rng.choice([" and ", " or "]), x("bool", d), ")")),
            (0.6, "text", lambda: e("(", x("str", d), rng.choice([" < ", " <= ", " == "]), x("str", d), ")")),
            (1, "meta", lambda: e("(", x("obj", d), rng.choice([" < ", " <= ", " > ", " >= ", " == ", " ~= "]), x("obj", d),
                ")")),
            (0.6, "bits", lambda: e("bit32.btest(", x("num", d), ", ", x("num", d), ")")),
            (0.6, None, lambda: e("(", self.prefix("rec"), "." + rng.choice(KEYS), rng.choice([" == nil", " ~= nil", " == 1"]),
                ")")),
            (1, None, lambda: e("(", self.call(d), " == ", x("any", 0), ")")),
        )()

    def make_arr(self, d):
        x, rng = self.ex, self.rng

        def plain():
            parts = [x("num", d) for _ in range(rng.choice([0, 1, 2, 3, 4, 6]))]
            if rng.random() < 0.25:
                parts.append(self.open(d))
            return e("{", *commas(parts), "}")
        return self.pick(
            (4, None, plain),
            (0.3, "table", lambda: e("{",
                ", ".join(str(rng.randint(0, 99)) for _ in range(rng.choice([15, 16, 17, 33, 60, 130]))), "}")),
            (0.6, "vararg", lambda: e("{", self.open(d), "}")),
            (0.5, "library", lambda: e("table.create(", rng.choice("0123"), ", ", x("num", d), ")")),
            (0.5, "library", lambda: e("table.pack(", self.open(d), ")")),
            (0.5, "library", lambda: e("table.move(", x("arr", 0), ", 1, 2, ", rng.choice("123"), rng.choice([")", ", {})"]))),
            (0.4, "library", lambda: e("table.clone(", x("arr", 0), ")")),
        )()

    def make_rec(self, d):
        x, rng = self.ex, self.rng

        def plain():
            keys = rng.sample(KEYS, rng.randint(1, 5))
            return e("{", *[s(key, " = ", x(rng.choice(["num", "num", "any", "str"]), d), ", ") for key in keys], "}")
        return self.pick(
            (3, None, plain),
            (2, "table", lambda: self.mixed(d)),
            (1, "keys", lambda: e("{",
                *[s("[", rng.choice(ODD), "] = ", x("any", d), rng.choice([", ", "; "])) for _ in range(rng.randint(1, 6))],
                    "}")),
            (0.5, "class", lambda: e("setmetatable(", plain(), ", {__index = ", x("rec", 0), "})")),
            (0.6, "constants", lambda: self.big()),
        )()

    def mixed(self, d):
        x, rng, parts = self.ex, self.rng, []
        for _ in range(rng.choice([1, 2, 3, 5, 8])):
            parts.append(self.rng.choice([
                lambda: s(x("any", d), ", "), lambda: s(rng.choice(KEYS), " = ", x("any", d), "; "),
                lambda: s("[", x(rng.choice(["num", "str"]), d), "] = ", x("any", d), ", ") if rng.random() < 0.6 else s("[",
                    rng.choice(ODD), "] = ", x("any", d), ", "),
                lambda: s("nil, "), lambda: s(rng.choice(KEYS), " = nil, "),
                    lambda: s("{", x("any", d), ", ", x("any", 0), "}, "),
                lambda: s(rng.choice(KEYS), " = ", self.closure(1)[0] if self.left > 0 else e("T"), ", "),
            ])())
        if rng.random() < 0.3:
            parts.append(s(self.open(d)))
        return e("{", *parts, "}")

    def big(self):
        """A large constant table."""
        rng, parts = self.rng, []
        size, sort = rng.choice([8, 20, 40, 90]), rng.choice(["fields", "rows", "sparse", "texts", "mixed"])
        for i in range(size):
            value = rng.choice([str(rng.randint(-5, 999)), str(rng.random())[:6], rng.choice(STRINGS), "true", "false",
                "nil"] + SPECIAL[:8])
            parts.append({
                "fields": f"f{rng.randint(0, size)} = {value}, ",
                    "rows": f"{{id = {i}, name = {rng.choice(STRINGS)}, {value}}}, ",
                "sparse": f"[{rng.randint(-3, size * 2)}] = {value}, ", "texts": f"{rng.choice(STRINGS)}, ",
                "mixed": rng.choice([f"{value}, ", f"[{rng.choice(ODD)}] = {value}, ", f"k{i} = {value}, "]),
            }[sort])
        return e("{", *[s(part) for part in parts], "}")

    def make_obj(self, d):
        x, rng = self.ex, self.rng
        return self.pick(
            (2, None, lambda: e("New(", x("num", d), ")")),
            (2, "method", lambda: self.chain(d)),
            (2, "meta", lambda: e("(", x("obj", d), rng.choice([" + ", " - ", " * ", " % ", " // ", " ^ ", " / "]),
                x(rng.choice(["num", "obj"]), d), ")")),
            (1, "meta", lambda: e("(", x("num", d), rng.choice([" + ", " - ", " * ", " / "]), x("obj", d), ")")),
            (0.5, "meta", lambda: e("(-", x("obj", d), ")")),
        )()

    def chain(self, d):
        x, rng = self.ex, self.rng
        node = [self.prefix("obj")]
        for _ in range(rng.choice([1, 1, 2, 3, 6 if "method" in self.subject else 3])):
            draw = rng.random()
            if draw < 0.5:
                node += [":add(", x("num", d), ")"]
            elif draw < 0.8:
                node += [":child(", x("any", d), ")"]
            elif self.left > 0:
                node += [":each(", self.closure(2, ["num", "obj"])[0], ")"]
        return e(*node)

    def make_vec(self, d):
        x, rng = self.ex, self.rng
        return rng.choice([
            lambda: e("vector.create(", x("num", d), ", ", x("num", d), ", ", x("num", d), ")"),
            lambda: e("(", x("vec", d), rng.choice([" + ", " - ", " * "]), x("vec", d), ")"),
            lambda: e("(", x("vec", d), rng.choice([" * ", " / ", " // "]), x("num", d), ")"),
            lambda: e("(-", x("vec", d), ")"),
            lambda: e(rng.choice(["vector.floor", "vector.abs", "vector.normalize", "vector.sign"]), "(", x("vec", d), ")"),
            lambda: e(rng.choice(["vector.zero", "vector.one"])),
        ])()

    def make_buf(self, d):
        return e(self.rng.choice(["buffer.create(16)", 'buffer.fromstring("0123456789abcdef")']))

    def make_fn(self, d):
        return self.closure()[0] if self.left > 0 else e("T")

    def make_nil(self, d):
        return e("nil")

    def make_any(self, d):
        x, rng = self.ex, self.rng
        return self.pick(
            (6, None, lambda: x(rng.choice(["num", "num", "str", "bool", "bool", "arr", "rec", "obj",
                "vec" if "vector" in self.used else "num"]), d)),
            (2, None, lambda: self.call(d)),
            (1.5, None, lambda: self.field(d)),
            (0.6, "vararg", lambda: e("(...)") if self.function.varargs else e("nil")),
            (0.4, None, lambda: x("fn", d)),
            (0.7, "error", lambda: e("(select(2, pcall(", x("fn", 0), ", ", x("num", 0), ")))")),
        )()

    def field(self, d, place=False):
        rng = self.rng
        table = self.prefix("rec")
        if place and not table.parts[0].isidentifier():
            table = e("T(", table, ")")  # no statement starts with a parenthesis
        return self.pick(
            (3, None, lambda: e(table, "." + rng.choice(KEYS))),
            (1, None, lambda: e(table, "[", self.ex("num", d), "]")),
            (1, None, lambda: e(table, "[", self.ex("str", d), "]")),
            (0.6, "keys", lambda: e(table, "[" + rng.choice(ODD) + "]")),
        )()

    def open(self, d):
        """Something that may give several values."""
        x, rng = self.ex, self.rng
        return self.pick(
            (3, None, lambda: e("..." if self.function.varargs else "Vals(2)")),
            (2, None, lambda: e("Vals(", x("num", d), ")")),
            (1, None, lambda: e(rng.choice(["unpack(", "table.unpack("]), x("arr", d), rng.choice([")", ", 1, 2)", ", 2)"]))),
            (2, None, lambda: self.call(d)),
            (1, "vararg", lambda: e("select(", rng.choice(["1", "2", "-1"]), ", ", x("num", 0), ", ",
                self.open(0) if d > 0 else "Vals(2)", ")")),
            (1, "error", lambda: e("pcall(", x("fn", 0), ", ", x("num", d), ")")),
            (0.6, "text", lambda: e("string.find(", x("str", 0), ', "', rng.choice(["a", "(.)(.)", "x*"]), '")')),
            (0.6, "library", lambda: e(rng.choice(["math.modf(", "math.frexp("]), x("num", d), ")")),
            (0.8, "method", lambda: e(self.chain(d), ":get(", x("any", d), ", ", self.open(0) if d > 0 else "Vals(2)", ")")),
            (0.5, "coroutine", lambda: e("coroutine.resume(coroutine.create(", x("fn", 0), "), ", x("num", 0), ")")),
        )()

    def call(self, d):
        """A call of a function of the program."""
        rng = self.rng
        name = self.variable("fn")
        if not name:
            return e(rng.choice(["T(", "Vals("]), self.ex("num", d), ")")
        kinds = self.about(name)[2] or ["any"]
        parts = [self.ex(kind, d) for kind in kinds]
        if rng.random() < 0.1 and parts:
            parts.pop()
        if rng.random() < 0.15:
            parts.append(self.open(d if d < 2 else 1))
        return e(name, "(", *commas(parts), ")")

    # functions

    def closure(self, size=None, kinds=None, body=None, small=False, name=None):
        rng = self.rng
        if kinds is None:
            kinds = [rng.choice(["num", "num", "any", "arr", "bool", "rec",
                "obj"]) for _ in range(rng.choice([0, 1, 1, 2, 2, 3]))]
        varargs = not small and self.on("vararg", 0.25)
        self.function = Function(varargs, self.function)
        self.scopes.append({})
        names = [self.name() for _ in kinds]
        for given, kind in zip(names, kinds):
            self.declare(given, kind)
        if body is not None:
            body = body()
        elif small:
            body = self.small()
        else:
            body = self.block(size or rng.choice([1, 2, 3, 4]) * (self.wide if self.function.outer.outer is None else 1))
            if rng.random() < 0.6 and not self.leaves(body):
                body.append(self.result())
        self.scopes.pop()
        self.function = self.function.outer
        return e("function(" + ", ".join(names + ["..."] * varargs) + ")\n", body, "end"), kinds

    def small(self):
        """What Luau -O2 copies to where it is called."""
        rng, body = self.rng, []
        for _ in range(rng.choice([0, 0, 1, 1, 2])):
            draw = rng.random()
            if draw < 0.35:
                body.append(self.local(1))
            elif draw < 0.6:
                body.append(s("if ", self.condition(1), " then\n", [self.result(1)], "end\n"))
            else:
                body.append(self.assign(1) or self.event(1))
        if rng.random() < 0.85:
            body.append(self.result(1))
        return body

    def result(self, depth=None):
        rng = self.rng
        draw = rng.random()
        if draw < 0.08:
            return s("return\n")
        if draw < 0.25:
            return s("return ", self.open(1), "\n")
        kinds = rng.choice([["any"], ["num"], ["num"], ["bool"], ["any", "any"], ["str"], ["num", "any", "num"]])
        return s("return ", *commas([self.ex(kind, depth) for kind in kinds]), "\n")

    # statements

    def leaves(self, body):
        return bool(body) and str(body[-1].parts[0]).split(" ")[0].strip() in ("return", "break", "continue")

    def block(self, count, before=()):
        self.scopes.append({})
        for name, kind in before:
            self.declare(name, kind)
        out = []
        for _ in range(count):
            if self.left <= 0 or self.function.locals > 90:
                break
            self.left -= 1
            made = self.statement()
            if made is not None:
                out.append(made)
        if self.function.loops and self.on("leave" if self.rng.random() < 0.5 else "continue", 0.12):
            out.append(s(self.rng.choice(["break\n", "continue\n", "continue\n"])))
        elif len(self.scopes) > 2 and self.on("leave", 0.08):
            out.append(self.result(1))
        elif self.rng.random() < 0.35:
            out.append(self.watch())
        self.scopes.pop()
        return out or [self.event(1)]

    def watch(self):
        """What some variables hold now."""
        found = [name for name in self.visible() if self.about(name)[0] != "fn"]
        if not found:
            return s("log(1)\n")
        if self.rng.random() < 0.5:
            found = found[-3:]
        self.rng.shuffle(found)
        return s("log(", ", ".join(found[:12]), ")\n")

    def simple(self):
        """Nothing deeper than this."""
        return self.rng.choice([self.local, lambda: self.assign() or self.local(), self.watch])()

    def statement(self):
        rng = self.rng
        if len(self.scopes) > self.most:
            return self.simple()
        return self.pick(
            (5, None, self.local), (4, None, lambda: self.assign() or self.local()), (3, None, self.event),
                (3.5, None, self.branch),
            (1.5, "numeric", self.numeric), (1.5, "generic", self.generic), (1.2, "repeat", self.repeat), (1, None, self.while_),
            (2, "small", self.local_function), (1.2, "error", self.protected), (0.8, "coroutine", self.coroutine),
                (0.35, "machine", self.machine),
            (0.6, "class", self.class_), (0.4, "recursion", self.recursive),
                (0.6, None, lambda: s("do\n", self.block(rng.choice([1, 2, 3])), "end\n")),
            (0.6, "buffer", self.store_buffer), (0.6, "library", self.library), (0.12, "locals", self.many_locals),
            (0.08, "locals", self.crowd),
                (0.6, "capture", self.capture),
            (0.5, "order", self.order), (0.3, "dead", self.dead), (1.5, None, self.watch),
        )()

    def event(self, depth=None):
        rng = self.rng
        if self.on("method", 0.15):
            return s(self.chain(1), ":" + rng.choice(["add", "child"]) + "(", self.ex("num", depth), ")\n")
        name = self.variable("fn")
        if name and rng.random() < 0.4:
            return s(self.call(self.deep - 1), "\n") if self.variable("fn") else None
        parts = [self.ex(rng.choice(["any", "num", "str", "bool"]), depth) for _ in range(rng.choice([1, 1, 2, 3]))]
        if rng.random() < 0.2:
            parts.append(self.open(1))
        return s(rng.choice(["log(", "log(", "T("]), *commas(parts), ")\n")

    KINDS = ["num", "num", "num", "any", "arr", "rec", "bool", "str", "obj"]

    def local(self, depth=None):
        rng = self.rng
        kinds = [rng.choice(self.KINDS + ["vec"] * ("vector" in self.subject) + ["buf"] * (
            "buffer" in self.subject)) for _ in range(rng.choice([1, 2, 2, 3, 5]) if self.on("many", 0.3) else 1)]
        names = [self.name() for _ in kinds]
        draw = rng.random()
        if draw < 0.07:
            node, kinds = s("local ", ", ".join(names), "\n"), ["any"] * len(kinds)
        elif len(kinds) > 1 and draw < 0.45:
            node, kinds = s("local ", ", ".join(names), " = ", self.open(1), "\n"), ["any"] * len(kinds)
        else:
            parts = [self.ex(kind, depth) for kind in kinds]
            if rng.random() < 0.08:
                parts.append(self.ex("any", 1))
            node = s("local ", ", ".join(names), " = ", *commas(parts), "\n")
        for name, kind in zip(names, kinds):
            self.declare(name, kind)
        return node

    def target(self, depth=1):
        """A place to store in and the kind that belongs there."""
        rng = self.rng
        found = [n for n in self.visible() if self.about(n)[0] not in ("fn", "self")]
        draw = rng.random()
        if found and draw < 0.6:
            name = rng.choice(found[-5:] if rng.random() < 0.5 else found)
            return e(name), self.about(name)[0]
        if draw < 0.75 and self.variable("rec"):
            return self.field(depth, True), "any"
        if draw < 0.85 and self.variable("arr"):
            return e(self.variable("arr"), "[",
                e("Num(", self.ex("num", depth), ")") if rng.random() < 0.5 else rng.choice(["1", "2", "3"]), "]"), "num"
        if draw < 0.92 and self.on("compound", 0.5):
            return e("T(", self.variable("rec") or "{a = 1, b = 2, c = 3}", ")", rng.choice([".a", ".b", '["c"]'])), "num"
        if draw < 0.97 and self.variable("obj"):
            return e(self.variable("obj"), rng.choice([".x", ".value", ".y"])), "num"
        return e(rng.choice(["Global", "Other"])), "num"

    def assign(self, depth=None):
        rng = self.rng
        place, kind = self.target()
        if self.on("compound", 0.35):
            if kind == "num":
                return s(place, " " + rng.choice(["+", "-", "*", "/", "%", "+", "//", "^"]) + "= ", self.ex("num", depth), "\n")
            if kind == "str":
                return s(place, " ..= ", self.ex(rng.choice(["str", "num"]), depth), "\n")
            if kind == "obj":
                return s(place, " " + rng.choice(["+", "-", "*"]) + "= ", self.ex(rng.choice(["num", "obj"]), depth), "\n")
        if self.on("many", 0.3):
            all_ = [(place, kind)] + [self.target() for _ in range(rng.choice([1, 1, 2, 3]))]
            if rng.random() < 0.15 and all(kind == "any" for _, kind in all_):
                return s(*commas([place for place, _ in all_]), " = ", self.open(1), "\n")
            return s(*commas([place for place, _ in all_]), " = ", *commas([self.ex(kind, depth) for _, kind in all_]), "\n")
        return s(place, " = ", self.ex(kind, depth), "\n")

    def order(self):
        """Values that are read beside calls that change them."""
        rng = self.rng
        name = self.variable(rng.choice(["num", "rec", "any"]))
        if not name:
            return self.local()
        kind = self.about(name)[0]
        change = f"(function() {name} = " + {"num": f"Num({name}) + 1", "rec": "{a = 9, b = 8, c = 7}",
            "any": "Cnt()"}[kind] + f" return {rng.choice(['1', '2', 'nil', name])} end)()"
        # `(if true then v else v)` is a copy that Luau makes before the next operand.
        copied = f"(if true then {name} else {name})"
        read = lambda: rng.choice([name, name, change, copied, name + (".a" if kind == "rec" else ""), f"T({name})"])
        parts = [read() for _ in range(rng.choice([2, 3, 4]))]
        if change not in parts:
            parts[rng.randrange(len(parts))] = change
        text = ", ".join(parts)
        other = self.name()
        fast = rng.choice(["math.max", "bit32.band", "math.min", "bit32.lshift", "rawequal", "math.pow"])
        first, second = parts[0], parts[1]
        return s(rng.choice([
            f"log({text})\n",
            f"local {other} = {{{text}}}\nlog({other})\n",
            f"log(pcall(function()\nreturn {fast}({first}, ({second}))\nend))\n",
            f"local {other} = {{}}\n{other}.a, {other}.b, {other}[1] = {first}, {second}, {name}\nlog({other})\n",
            f"log({{x = {first}, y = {second}, {name}}})\n",
            f"log((tostring({first}) .. tostring({second})), {name})\n",
            f"log(({first}) == ({second}), {name})\n",
            f"log(tostring({first} or {second}), tostring({second} and {first}))\n",
            f"local {other}1, {other}2 = {first}, {second}\nlog({other}1, {other}2, {name})\n",
        ]))

    def branch(self):
        rng = self.rng
        parts = ["if ", self.condition(None), " then\n", self.block(rng.choice([1, 1, 2, 3]))]
        while rng.random() < 0.3:
            parts += ["elseif ", self.condition(None), " then\n", self.block(rng.choice([1, 2]))]
        if rng.random() < 0.45:
            parts += ["else\n", self.block(rng.choice([1, 1, 2]))]
        return s(*parts, "end\n")

    def turns(self, before=()):
        self.function.loops += 1
        body = self.block(self.rng.choice([1, 2, 3, 4]), before)
        self.function.loops -= 1
        return body

    def numeric(self):
        rng = self.rng
        name = self.name()
        first, last, step = rng.choice([
            ("1", "3", ""), ("1", "4", ", 2"), ("3", "1", ", -1"), ("0", "1", ", 0.25"), ("1", "0", ""), ("1", "0", ", -0.5"),
                ("10", "1", ", -4"), ("-1", "1", ""), ("1", "3", ", 1e300"),
            ("0.1", "0.5", ", 0.1"), ("1", "0/0", ""), ("0/0", "3", ""), ("1/0", "1/0", ", -1/0"), ("5", "5", ""),
                ("2^53", "2^53 + 2", ", 1"), ("1", "2", ", 0/0"), ("0", "-0", ", 1"), ("1", "-1/0", ", -1e308")])
        first, last = e(first), e(last)
        if rng.random() < 0.4:
            first, last, step = e("Num(", self.ex("num", 1), ") % 5"), e("Num(", self.ex("num", 1),
                ") % 7"), rng.choice(["", ", 1", ", 2", ", -1"])
        self.scopes.append({})
        step = [step] if step == "" or rng.random() < 0.7 else [", T(", step[2:], ")"]
        self.scopes.pop()
        return s(f"for {name} = ", first, ", ", last, *step, " do\n", self.turns([(name, "num")]), "end\n")

    def generic(self):
        rng, x = self.rng, self.ex
        names = [self.name() for _ in range(rng.choice([1, 2, 2, 2, 3]))]
        kinds = ["any"] * 3
        source = self.pick(
            (2, None, lambda: ["ipairs(", x("arr", 1), ")"]), (2, None, lambda: [x("arr", 1)]),
                (1, None, lambda: ["next, ", x("arr", 1)]), (1, None, lambda: ["pairs(", x("arr", 1), ")"]),
            (1.5, None, lambda: ["Iter(", rng.choice("0123"), ")"]), (1, "meta", lambda: [x("obj", 1)]),
                (1, "text", lambda: ["string.gmatch(", x("str", 1), ', "', rng.choice([".", "(.)(.)", "%a+"]), '")']),
            (1, "coroutine", lambda: ["coroutine.wrap(", self.closure(2, [], self.yielding)[0], ")"]),
            (1, "class", lambda: ["setmetatable({}, {__iter = function() return ", "Iter(2) end})"]),
            (0.7, None, lambda: ["next, ", x("arr", 0), ", ", rng.choice(["nil", "1"])]),
        )()
        return s("for ", ", ".join(names), " in ", *source, " do\n", self.turns(list(zip(names, kinds))), "end\n")

    def counter(self):
        self.fresh += 1
        name, most = f"n{self.fresh}", self.rng.choice("1234")
        return name, most, s(f"{name} += 1\n")

    def while_(self):
        rng = self.rng
        name, most, count = self.counter()
        if rng.random() < 0.3:
            body = [count, s(f"if {name} > {most} then\n", [s("break\n")], "end\n"), *self.turns()]
            return s(f"local {name} = 0\nwhile true do\n", body, "end\n")
        test = [f"{name} < {most}"] + ([rng.choice([" and ", " and ", " and not "]),
            self.condition(1)] if rng.random() < 0.6 else [])
        return s(f"local {name} = 0\nwhile ", *test, " do\n", [count, *self.turns()], "end\n")

    def repeat(self):
        """`until` sees the locals of the body, and closures may hold them."""
        rng = self.rng
        name, most, count = self.counter()
        self.scopes.append({})
        self.function.loops += 1
        body = []
        for _ in range(rng.choice([1, 2, 3, 4])):
            if self.left > 0:
                self.left -= 1
                made = self.statement()
                if made is not None:
                    body.append(made)
        test = [f"{name} >= {most}"] + ([rng.choice([" or ", " or ", " or not "]),
            self.condition(1)] if rng.random() < 0.7 else [])
        self.function.loops -= 1
        self.scopes.pop()
        return s(f"local {name} = 0\nrepeat\n", [count, *body], "until ", *test, "\n")

    def local_function(self):
        name = self.name()
        small = self.rng.random() < 0.7
        closure, kinds = self.closure(small=small)
        self.declare(name, "fn", kinds)
        if self.rng.random() < 0.15:
            return s(f"local {name} = ", closure, "\n")
        return s(closure.parts[0].replace("function(", f"local function {name}(", 1), *closure.parts[1:], "\n")

    def recursive(self):
        rng = self.rng
        name = self.name()
        self.declare(name, "fn", ["num"])
        self.function = Function(False, self.function)
        inner = self.name()
        while inner == name:
            inner = self.name()
        self.scopes.append({})
        self.declare(inner, "num")
        body = [s(f"if {inner} <= 0 then\n", [self.result(1)], "end\n")] + self.block(rng.choice([0, 1, 2]))
        if self.leaves(body):
            body.pop()
        body.append(s(rng.choice([f"return {name}({inner} - 1)\n", f"return {inner} + Num({name}({inner} - 1))\n",
            f"return {inner}, {name}({inner} - 1)\n", f"{name}({inner} // 2 - 1)\n"])))
        self.scopes.pop()
        self.function = self.function.outer
        return s(f"local function {name}({inner})\n{inner} = math.min({inner}, 5)\n", body, f"end\nlog({name}(",
            rng.choice("0123"), "))\n")

    def protected(self):
        rng = self.rng
        self.function = Function(False, self.function)
        body = self.block(rng.choice([1, 2, 3]))
        if rng.random() < 0.6 and not self.leaves(body):
            body.append(rng.choice([lambda: s("error(", self.ex("any", 1), ")\n"),
                lambda: s("error({code = ", self.ex("num", 1), "})\n"),
                    lambda: s("error(", self.ex("str", 1), ", ", rng.choice("012"), ")\n"),
                                    lambda: s("local _ = nil + ", self.ex("num", 0), "\n"),
                                        lambda: s("assert(", self.condition(1), ", ", self.ex("any", 0), ")\n")])())
        self.function = self.function.outer
        names = [self.name(), self.name()]
        draw = rng.random()
        if draw < 0.6:
            head = ["local ", ", ".join(names), " = pcall(function()\n", body, "end)\n"]
        elif draw < 0.8:
            head = ["local ", ", ".join(names), " = xpcall(function()\n", body, "end, function(problem)\nlog(problem)\nreturn ",
                rng.choice(["problem", "type(problem)", "1"]), "\nend)\n"]
        else:
            return s("if not pcall(function()\n", body, "end) then\n", self.block(1), "end\n")
        node = s(*head)
        self.declare(names[0], "any")
        self.declare(names[1], "any")
        return node

    def yielding(self):
        rng, body = self.rng, []
        self.function.coroutine = True
        for _ in range(rng.choice([1, 2, 3])):
            body.append(rng.choice([
                lambda: s("coroutine.yield(", *commas([self.ex("any", 1) for _ in range(rng.choice([1, 2]))]), ")\n"),
                lambda: s("log(coroutine.yield(", self.ex("num", 1), "))\n"),
                lambda: s("for i = 1, 2 do\n", [s("coroutine.yield(i, ", self.ex("any", 1), ")\n")], "end\n"),
                lambda: s("if ", self.condition(1), " then\n", [s("coroutine.yield(", self.ex("num", 1), ")\n")], "end\n"),
                lambda: s("pcall(function()\n",
                    [s("coroutine.yield(", self.ex("num", 0), ")\n"), s("error(", self.ex("any", 0), ")\n")], "end)\n"),
            ])())
        return body

    def coroutine(self):
        rng = self.rng
        name = self.name()
        body = self.closure(3, None, self.yielding)[0]
        self.declare(name, "fn", ["any"])
        if rng.random() < 0.6:
            return s(f"local {name} = coroutine.wrap(", body, ")\n",
                *[s(f"log(pcall({name}, ", self.ex("any", 1), "))\n") for _ in range(rng.choice([1, 2, 3]))])
        other = self.name() + "t"
        return s(f"local {other} = coroutine.create(", body,
            f")\nlocal function {name}(...)\nreturn coroutine.resume({other}, ...)\nend\n",
                 s("while coroutine.status(", other, ') ~= "dead" do\n', [s(f"log({name}(", self.ex("num", 1), "))\n")],
                     "end\n") if rng.random() < 0.5 else s(f"log({name}(1))\n"))

    def machine(self):
        """States and jumps between them, written with a loop and a variable."""
        rng = self.rng
        state, fuel = self.name() + "s", self.counter()[0]
        size = rng.choice([3, 4, 5, 8, 12]) if self.left > 5 else 3
        labels = rng.choice([[str(i) for i in range(1, size + 1)], [f'"s{i}"' for i in range(size)],
            [str(rng.randint(1, 5000)) + f"{i:02d}" for i in range(size)]])
        self.declare(state, "self")
        self.function.loops += 1

        def jump():
            other = lambda: rng.choice(labels + ["nil"])
            draw = rng.random()
            if draw < 0.35:
                return s(f"{state} = {other()}\n")
            if draw < 0.6:
                return s("if ", self.condition(1), " then\n", [s(f"{state} = {other()}\n")], "else\n",
                    [s(f"{state} = {other()}\n")], "end\n")
            if draw < 0.75:
                return s("if ", self.condition(1), " then\n", [s(f"{state} = {other()}\n"), s("continue\n")],
                    f"end\n{state} = {other()}\n")
            if draw < 0.85:
                return s(f"{state} = ", self.condition(1), f" and {rng.choice(labels)} or {rng.choice(labels)}\n")
            return s(f"{state} = if ", self.condition(1), f" then {other()} else {other()}\n")
        parts = [s(f"{fuel} += 1\nif {fuel} > {rng.choice([5, 9, 20])} then\n", [s("break\n")], "end\n")]
        arms = []
        for at, label in enumerate(labels):
            block = self.block(rng.choice([1, 1, 2]))
            if not self.leaves(block):
                block.append(jump())
            sign = "~=" if False else "=="
            arms += [("if " if at == 0 else "elseif ") + f"{state} {sign} {label}" + (
                f" or {state} == {rng.choice(labels)}" if rng.random() < 0.1 else "") + " then\n", block]
        if rng.random() < 0.5:
            arms += ["else\n", [s("break\n")] if rng.random() < 0.6 else [s(f"{state} = {labels[0]}\n")]]
        else:
            parts.append(s(f"if {state} == nil then\n", [s("break\n")], "end\n"))
        self.function.loops -= 1
        loop = rng.choice([("while true do\n", "end\n"), (f"while {state} do\n", "end\n"), ("repeat\n", f"until not {state}\n")])
        if rng.random() < 0.15:
            # The other way to write it: functions in a table.
            made = [s(f"[{label}] = function()\n", self.plain_block(), s(f"return {rng.choice(labels + ['nil'])}\n"),
                "end,\n") for label in labels]
            return s(f"local {state}, {fuel} = {labels[0]}, 0\nlocal {state}t = {{\n", *made,
                f"}}\nwhile {state} and {fuel} < 9 do\n{fuel} += 1\n{state} = {state}t[{state}]()\nend\nlog({state}, {fuel})\n")
        return s(f"local {state}, {fuel} = {rng.choice(labels)}, 0\n", loop[0], [*parts, s(*arms, "end\n")], loop[1],
            f"log({state}, {fuel})\n")

    def plain_block(self):
        self.function = Function(False, self.function)
        body = self.block(1)
        self.function = self.function.outer
        while self.leaves(body):
            body.pop()
        return body

    def class_(self):
        rng = self.rng
        name, meta = self.name() + "C", self.name()
        methods = []
        for at in range(rng.choice([1, 2, 3])):
            self.scopes.append({"self": ("rec", self.function, None)})
            closure, _ = self.closure(2, ["num"])
            self.scopes.pop()
            methods.append(s(closure.parts[0].replace("function(", f"function {name}:m{at}(", 1), *closure.parts[1:], "\n"))
        self.declare(name + "i", "rec")
        calls = [s(f"log({name}i:m{rng.randrange(len(methods))}(", self.ex("num", 1), "))\n") for _ in range(rng.choice([1, 2]))]
        new = f"local self = setmetatable({{a = 1, b = 2}}, {name})\nself.c = ...\nreturn self\nend\n"
        return s(f"local {name} = {{}}\n{name}.__index = {name}\nfunction {name}.new(...)\n", new, *methods,
                 f"local {name}i = {name}.new(", self.open(1), ")\n", *calls)

    def store_buffer(self):
        rng = self.rng
        name = self.variable("buf")
        if not name:
            name = self.name()
            self.declare(name, "buf")
            return s(f"local {name} = buffer.create(16)\n")
        sort, value = rng.choice([("u8", "bits"), ("i16", "bits"), ("f64", "num"), ("u32", "bits"), ("f32", "num")])
        return s(f"buffer.write{sort}({name}, ", rng.choice(["0", "1", "4", "8"]), ", ", self.ex("num", 1), ")\n",
            f"log({name})\n" if rng.random() < 0.5 else "")

    def library(self):
        rng, x = self.rng, self.ex
        name = self.variable("arr")
        if not name:
            return self.local()
        return self.pick(
            (1, None, lambda: s(f"table.insert({name}, ", x("num", 1), ")\n")),
                (1, None, lambda: s(f"table.insert({name}, 1, ", x("num", 1), ")\n")),
            (1, None, lambda: s(f"log(table.remove({name}", rng.choice([")", ", 1)"]), ")\n")),
            (1, None, lambda: s(f"log(pcall(table.sort, {name}, function(l, r)\n", self.watch(), "return ",
                rng.choice(["l < r", "l > r", "Num(l) < Num(r)"]), "\nend))\n")),
            (0.6, None, lambda: s(f"log(table.find({name}, ", x("num", 1), "), table.maxn(", name, f"), next({name}))\n")),
            (0.5, None, lambda: s(f"table.clear({name})\n")),
        )()

    def capture(self):
        """Closures over the variables of loops, kept and called later; two that share one."""
        rng = self.rng
        kept, i = self.name() + "_f", self.name()
        self.fresh += 1
        own = f"w{self.fresh}"
        self.function.loops += 1
        inner = self.block(rng.choice([0, 1, 2]), [(i, "num"), (own, "num")])
        self.function.loops -= 1
        keep = s(rng.choice([f"{kept}[#{kept} + 1] = function(d)\n{own} += d\n{rng.choice(['', i + ' += 1'])}\nreturn {own}, {i}\nend\n",
                             f"table.insert({kept}, function()\n{own} *= 2\nreturn {own}\nend)\n"
                             f"table.insert({kept}, function()\nreturn {own}, {i}\nend)\n",
                             f"{kept}[#{kept} + 1] = function(d)\nlocal old = {own}\n{own} = d\nreturn old\nend\n{own} += 1\n"]))
        head = rng.choice([f"for {i} = 1, 3 do\nlocal {own} = {i} * 10\n", f"for _, {i} in {{4, 5, 6}} do\nlocal {own} = {i}\n",
            f"local {i} = 0\nwhile {i} < 3 do\n{i} += 1\nlocal {own} = {i}\n",
                           f"for {i} = 1, 3 do\nlocal {own}\nif {i} > 1 then {own} = {i} else {own} = 7 end\n"])
        body = [keep, *inner] if rng.random() < 0.6 or self.leaves(inner) else [*inner, keep]
        return s(f"local {kept} = {{}}\n", head, body, f"end\nfor _, f in {kept} do\nlog(f(", rng.choice("123"),
            f"))\nend\nfor _, f in {kept} do\nlog(pcall(f, 1))\nend\n")

    def crowd(self):
        """Blocks with more variables than one function can have at once: which stood in one no bytecode tells."""
        rng, out = self.rng, []
        for _ in range(rng.choice([2, 3, 4])):
            self.fresh += 1
            base, size = f"r{self.fresh}_", rng.randint(30, rng.choice([60, 100, 160]))
            names, body, before = [], [], self.function.locals
            self.function.locals += size
            self.scopes.append({})

            def old():
                return rng.choice(names[-rng.choice([5, 40, 400]):]) if names and rng.random() < 0.7 else rng.choice(["1", "Cnt()"])

            def value():
                return rng.choice([old(), old(), f"T({old()})", f"({old()} == {old()} and {old()} or {old()})",
                    f"(if {old()} == {old()} then {old()} else {old()})", f"(function() return {old()} end)()"])

            while len(names) < size:
                own = [f"{base}{len(names) + i}" for i in range(rng.choice([1, 2, 5, 10]))]
                body.append(s("local ", ", ".join(own), " = ", ", ".join(value() for _ in own), "\n"))
                names += own
                self.declare(own[0], "num")
                self.function.locals -= 1
                if rng.random() < 0.3:
                    made = self.statement()
                    if made is not None and not self.leaves([made]):
                        body.append(s("do\n", [made], "end\n"))
            for _ in range(rng.choice([1, 2, 3])):
                body.append(s("log(", ", ".join(rng.choice(names) for _ in range(rng.randint(5, 60))), ")\n"))
            self.scopes.pop()
            self.function.locals = before
            out.append(s("do\n", body, "end\n"))
        return s(*([made] for made in out))

    def many_locals(self):
        """More variables than fit into registers with ease."""
        rng = self.rng
        self.fresh += 1
        size, base = rng.choice([40, 90, 90, 130]), f"r{self.fresh}_"
        self.function.locals += size
        names = [f"{base}{i}" for i in range(size)]
        out = []
        at = 0
        while at < size:
            count = rng.choice([1, 1, 5, 20])
            group = names[at:at + count]
            at += count
            out.append(s("local ", ", ".join(group), " = ",
                ", ".join(rng.choice([str(i), "Cnt()", "T(1)",
                    f"{rng.choice(names[:max(1, at - count)]) if at > count else 0}"]) for i, _ in enumerate(group)), "\n"))
        for _ in range(rng.choice([3, 10, 30])):
            a, b, c = (rng.choice(names) for _ in range(3))
            out.append(s(rng.choice([f"{a} = {b} + {c}\n", f"{a}, {b} = {b}, {a}\n", f"if {a} < {b} then\n{c} += 1\nend\n",
                f"{a} = T({b})\n", f"log({a}, {b}, {c})\n"])))
        some = rng.sample(names, 8)
        out.append(s(f"log((function()\n{some[0]} += 1\nreturn {' + '.join(some)}\nend)())\n") if rng.random() < 0.5 else s(
            f"log({', '.join(names[:60])})\n"))
        for name in rng.sample(names, 5):
            self.declare(name, "num")
            self.function.locals -= 1
        return s(*out)

    def dead(self):
        rng = self.rng
        return s(rng.choice(["while false do\n", "if false then\n", "do\n"]), self.block(1),
            "end\n") if rng.random() < 0.6 else s("local _ = ", self.ex("any", 1), "\n")

    def program(self):
        rng, body = self.rng, []
        while self.left > 0:
            if rng.random() < 0.55 and self.function.locals < 110:
                self.left -= 1
                made = self.statement()
                if made is not None:
                    body.append(made)
            else:
                closure = self.closure(kinds=["num", "any"][:rng.choice([0, 1, 2])])[0]
                body.append(s("log(pcall(", closure, ", ", self.ex("num", 1), ", ", self.ex("any", 1), "))\n"))
        body.append(self.watch())
        if rng.random() < 0.4:
            body.append(self.result())
        return s(body)


class Dense(Maker):
    """Few variables, stored into again and again: values that meet at joins, go round loops, change places and are copied.
    Nothing in between can be noticed, so all of it may be moved."""

    KINDS = ["num", "num", "num", "bool", "any"]

    def __init__(self, seed):
        super().__init__(seed)
        self.rng = rng = random.Random(f"dense:{seed}")
        self.left = rng.choice([10, 20, 30, 45, 70, 120])
        self.deep = rng.choice([1, 1, 1, 2, 2, 3])
        self.traced = rng.choice([0, 0, 0.05, 0.2])
        self.few = rng.choice([2, 3, 4, 5, 6, 9, 14])
        self.cells = rng.choice([0, 0, 0.3, 1, 2])
        self.helpers = rng.choice([0, 0.5, 2, 4])
        self.noise = rng.choice([0, 0.1, 0.5, 1.5])
        self.loose = rng.choice([0.3, 1, 1, 3])
        self.stay = rng.random() < 0.5

    def make_num(self, d):
        x = self.ex
        rng = self.rng
        draw = rng.random()
        if draw < 0.7:
            return e("(", x("num", d), rng.choice([" + ", " - ", " * ", " + ", " - ", " % ", " // "]), x("num", d), ")")
        if draw < 0.8 and self.variable("fn"):
            return e("Num(", self.call(min(d, 1)), ")")
        if draw < 0.9:
            return self.choice("num", d)
        return e(rng.choice(["math.max(", "math.min(", "bit32.bxor("]), x("num", d), ", ", x("num", d),
            ")") if draw < 0.96 else e("Cnt()")

    def literal(self, kind):
        rng = self.rng
        if kind in ("buf", "vec", "nil"):
            return super().literal(kind)
        return e({"num": lambda: rng.choice(["0", "1", "2", "3", "4", "5", "7", "10"]),
            "bool": lambda: rng.choice(["true", "false"]), "any": lambda: rng.choice(["nil", "1", "false", '"s"', "true"]),
                  "str": lambda: '"s"', "arr": lambda: "{1, 2}", "rec": lambda: "{a = 1}", "obj": lambda: "New(1)",
                      "fn": lambda: "T"}[kind]())

    def make_bool(self, d):
        x, rng = self.ex, self.rng
        draw = rng.random()
        if draw < 0.5:
            return e("(", x("num", d), rng.choice([" < ", " <= ", " > ", " >= ", " == ", " ~= "]), x("num", d), ")")
        if draw < 0.6:
            return e("(", x("any", d), rng.choice([" == ", " ~= "]), x("any", d), ")")
        if draw < 0.75:
            return e("(not ", self.condition(d), ")")
        return e("(", self.condition(d), rng.choice([" and ", " or "]), self.condition(d), ")") if rng.random() < 0.3 else e(
            "(", self.condition(d), rng.choice([" and ", " or "]), x("bool", d), ")")

    def make_any(self, d):
        rng = self.rng
        if rng.random() < 0.3 and self.variable("fn"):
            return self.call(min(d, 1))
        return self.ex(rng.choice(["num", "bool", "num"]), d)

    def make_rec(self, d):
        return e("{a = ", self.ex("num", d), ", b = ", self.ex("any", d), "}")

    def make_arr(self, d):
        return e("{", self.ex("num", d), ", ", self.ex("num", d), "}")

    def target(self, depth=1):
        found = [n for n in self.visible() if self.about(n)[0] not in ("fn", "self", "arr", "rec")]
        if not found:
            return e("Global"), "num"
        name = self.rng.choice(found[-self.few:] if self.rng.random() < 0.7 else found)
        return e(name), self.about(name)[0]

    def assign(self, depth=None):
        rng = self.rng
        draw = rng.random()
        found = [n for n in self.visible("num")]
        if draw < 0.15 and len(found) > 1:
            names = rng.sample(found, min(len(found), rng.choice([2, 2, 3])))
            other = names[1:] + names[:1]
            return s(", ".join(names), " = ", ", ".join(other), "\n")
        if draw < 0.35 and found:
            return s(rng.choice(found), " ", rng.choice(["+=", "-=", "*=", "%=", "+="]), " ", self.ex("num", 1), "\n")
        if draw < 0.5 and found:
            return s(rng.choice(found), " = ", rng.choice(found), "\n")
        if draw < 0.6:
            targets = [self.target() for _ in range(rng.choice([2, 3]))]
            return s(*commas([place for place, _ in targets]), " = ", *commas([self.ex(kind, 1) for _, kind in targets]), "\n")
        place, kind = self.target()
        return s(place, " = ", self.ex(kind, depth), "\n")

    def statement(self):
        if len(self.scopes) > self.most:
            return self.simple()
        few = len(self.visible()) < self.few
        cells, helpers = self.cells, self.helpers
        return self.pick(
            (6 if few else 1, None, self.local), (6, None, self.assign), (self.noise, None, self.watch), (4, None, self.branch),
            (1.2, None, self.numeric), (0.3, None, self.generic), (0.8, None, self.repeat), (1.2, None, self.while_),
            (helpers, None, self.local_function), (cells, None, self.cell), (cells / 2, None, self.capture),
                (0.4, None, lambda: s("do\n", self.block(self.rng.choice([1, 2, 3])), "end\n")),
            (0.3, None, self.machine), (0.5, None, self.found), (0.2, None, self.dead), (0.15, None, self.protected),
                (0.3, None, self.event),
        )()

    def leave_or(self):
        return self.rng.random() < 0.12 * self.loose

    def block(self, count, before=()):
        self.scopes.append({})
        for name, kind in before:
            self.declare(name, kind)
        out = []
        for _ in range(count):
            if self.left <= 0 or self.function.locals > 90:
                break
            self.left -= 1
            made = self.statement()
            if made is not None:
                out.append(made)
        if self.function.loops and self.leave_or():
            out.append(s(self.rng.choice(["break\n", "continue\n", "break\n"])))
        elif len(self.scopes) > 2 and self.rng.random() < 0.06 * self.loose:
            out.append(self.result(1))
        self.scopes.pop()
        return out or [self.assign(1)]

    def numeric(self):
        rng = self.rng
        name = self.name()
        head = rng.choice(["1, 3", "1, 2", "1, 4", "3, 1, -1", "1, 1", "2, 1"])
        head = [head] if rng.random() < 0.6 else ["1, math.min(4, ", self.ex("num", 1), ")"]
        return s(f"for {name} = ", *head, " do\n", self.turns([(name, "num")]), "end\n")

    def generic(self):
        names = [self.name(), self.name()]
        return s(f"for {names[0]}, {names[1]} in ", self.rng.choice(["{4, 5, 6}", "ipairs({4, 5})", "Iter(3)", "{}"]), " do\n",
            self.turns([(names[0], "any"), (names[1], "num")]), "end\n")

    def cell(self):
        """A closure that writes or reads what is here, called now or later."""
        rng = self.rng
        found = self.visible("num")
        if not found:
            return self.local()
        name, a, b = self.name(), rng.choice(found), rng.choice(found)
        body = rng.choice([f"{a} += 1\nreturn {b}\n", f"{a} = d\n", f"return {a} + {b}\n", f"{a}, {b} = {b}, {a}\nreturn {a}\n",
            f"local old = {a}\n{a} = {b} + d\nreturn old\n"])
        self.declare(name, "fn", ["num"])
        return s(f"local function {name}(d)\n{body}end\n")

    def found(self):
        """A flag that a loop sets, a value that it finds."""
        rng = self.rng
        self.fresh += 1
        name, value = f"q{self.fresh}", self.name()
        self.declare(value, "any")
        self.function.loops += 1
        body = self.block(rng.choice([0, 1]), [("j", "num")])
        self.function.loops -= 1
        if self.leaves(body):
            body.pop()
        test = self.condition(1)
        return s(rng.choice([
            lambda: s(f"local {name} = false\nlocal {value}\nfor j = 1, 3 do\n", body, "if ", test,
                f" then\n{name} = true\n{value} = j\nbreak\nend\nend\nif not {name} then\n", [self.assign(1)], "end\n"),
            lambda: s(f"local {value}\nfor j = 1, 3 do\n", body, "if ", test, f" then\n{value} = j\nbreak\nend\nend\n"),
            lambda: s(f"local {value} = 0\nlocal {name} = 0\nwhile {name} < 4 and not ", test, f" do\n{name} += 1\n", body,
                f"{value} += {name}\nend\n"),
            lambda: s(f"local {value}\nlocal {name} = 0\nrepeat\n{name} += 1\n", body, f"{value} = {name}\nuntil {name} > 2 or ",
                test, "\n"),
        ])())

    def program(self):
        rng, body = self.rng, []
        while self.left > 0:
            names = [self.name() for _ in range(rng.choice([0, 1, 2, 3]))]
            self.function = Function(False, self.function)
            self.scopes.append({})
            for name in names:
                self.declare(name, "num")
            made = self.block(rng.choice([3, 5, 8, 12]) * self.wide)
            if not self.leaves(made):
                inner = [n for n in self.visible() if self.about(n)[0] not in ("fn", "self")]
                made.append(s("return ", ", ".join(rng.sample(inner, min(len(inner), 8))),
                    "\n") if inner and rng.random() < 0.9 else s("return\n"))
            self.scopes.pop()
            self.function = self.function.outer
            self.fresh += 1
            name = f"run{self.fresh}"
            if rng.random() < 0.15 and self.function.locals < 60:
                body.append(s("do\n", self.block(4), "end\n"))
            body.append(s(f"{'local ' if self.function.locals < 150 else ''}function {name}(" + ", ".join(names) + ")\n", made,
                "end\n"))
            self.function.locals += 1
            body.append(s(f"for i = 0, 3 do\nlog(pcall({name}, i, 3 - i, i * i))\nend\n"))
            if rng.random() < 0.3 and self.left > 0:
                body += self.block(3)
        while body and self.leaves(body):
            body.pop()
        # What cannot be last in a chunk: a `return` in between.
        return s([part for at, part in enumerate(body) if at + 1 == len(body) or not self.leaves([part])])


class Helpers(Maker):
    """Small functions that Luau -O2 copies to where they are called, with constants that fold in the copy, in every place a
    call can stand; the same code written by hand beside them."""

    def __init__(self, seed):
        super().__init__(seed)
        self.rng = rng = random.Random(f"helpers:{seed}")
        self.left = rng.choice([6, 12, 20, 30, 45])
        self.deep = rng.choice([1, 1, 2, 2, 3])
        self.traced = rng.choice([0, 0.05, 0.1])
        self.folded = rng.choice([0.2, 0.5, 0.8])
        self.made = []

    BODIES = [
        ("nn", "if P then\nreturn Q\nend\nreturn nil\n"),
            ("n", "if P == 1 then\nlog('one')\nelseif P == 2 then\nlog('two')\nreturn 9\nelse\nlog('more', P)\nend\nreturn P\n"),
        ("nn", "local t = {}\nfor i = 1, P do\nt[i] = Q\nend\nreturn t\n"), ("sn", 'return P .. "-" .. Q\n'),
            ("sn", "return `{P}:{Q}!`\n"), ("an", "P = P or 5\nreturn P\n"),
        ("n", "Global = (Global or 0) + P\nreturn Global\n"), ("nn", "return function()\nP += 1\nreturn P + Q\nend\n"),
            ("nn", "local a, b = Q, P\nreturn a, b\n"), ("a", "if not P then\nreturn\nend\nlog(P)\n"),
        ("nn", "while P > 0 do\nP -= 1\nif P == Q then\nreturn P\nend\nend\nreturn -1\n"), ("aa", "return P and Q or P\n"),
            ("aa", "return (P or Q), (P and Q)\n"), ("nn", "if P > Q then\nP, Q = Q, P\nend\nreturn Q - P\n"),
        ("sn", "return string.sub(P, 1, Q)\n"), ("n", "return bit32.band(P, 255)\n"), ("nn", "return math.floor(P / Q)\n"),
            ("nn", "return vector.create(P, Q, 0)\n"), ("a", 'return type(P) == "number" and P or 0\n'),
        ("s", "return #P\n"), ("s", "return P:upper()\n"),
            ("n", "local s = 0\nfor _, v in {1, 2, P} do\ns += v\nend\nreturn s\n"), ("rn", "P.a = (P.a or 0) + Q\nreturn P\n"),
                ("rs", "return P[Q]\n"), ("rs", "P[Q] = 1\n"),
        ("n", "return if P < 2 then P else P * 2\n"),
            ("n", "if P == 0 then\nreturn 'zero'\nend\nif P == 1 then\nreturn 'one'\nend\nreturn 'many'\n"),
                ("nn", "log(P)\nlog(Q)\nreturn P + Q\n"),
        ("a", "return tostring(P)\n"), ("a", "return not P\n"), ("aa", "return P == Q\n"), ("nn", "return P < Q, P, Q\n"),
            ("n", "return {P, P + 1, k = P}\n"), ("n", "return {x = P, y = {P}}\n"), ("f", "return P(1)\n"),
                ("fn", "log(P(Q))\n"),
        ("a", "local kept = P\nlog(kept)\nkept = 2\nreturn kept, P\n"), ("n", "P += 1\nlog(P)\nP *= 2\nreturn P\n"),
            ("nn", "return P, Q, P\n"), ("n", "for i = P, 3 do\nif i == 2 then\nreturn i\nend\nlog(i)\nend\n"),
        ("n", "repeat\nP += 1\nlocal done = P > 3\nuntil done\nreturn P\n"),
            ("aa", "if P == nil then\nP = Q\nend\nif P == nil then\nreturn 0\nend\nreturn P\n"), ("", "return Cnt()\n"),
                ("", "log('called')\n"), ("n", "error('e' .. P)\n"),
        ("a", "assert(P, 'no')\nreturn P\n"), ("o", "return P:add(1):get()\n"), ("on", "return P + Q\n"),
            ("on", "P.x = Q\nreturn P.zero, P.y\n"), ("sn", "return string.rep(P, Q)\n"), ("nn", "return bit32.lshift(P, Q)\n"),
        ("ss", "return P < Q\n"), ("sa", "return string.format('%s=%s', P, tostring(Q))\n"),
            ("n", "return -P, P // 2, P % 3, P ^ 2\n"),
                ("a", "if P then\nif P == 1 then\nreturn 1\nend\nelse\nlog('no')\nend\nreturn 2\n"),
        ("n", "local v = {4, 5, 6}\nreturn v[P]\n"), ("n", "local v = {a = P}\nv.b = v.a + 1\nreturn v.b, v\n"),
            ("nn", "local x = P\ndo\nlocal y = Q\nx += y\nend\nreturn x\n"),
    ]
    SORTS = {"n": "num", "s": "str", "a": "any", "r": "rec", "f": "fn", "o": "obj"}

    def helper(self):
        """A function to copy: one of the bodies above, drawn statements, or one that calls another."""
        rng = self.rng
        draw = rng.random()
        name = self.name()
        if draw < 0.62 or not self.made and draw < 0.75:
            sorts, body = rng.choice(self.BODIES)
            kinds = [self.SORTS[sort] for sort in sorts]
            names = [self.name() + str(at) for at in range(len(kinds))]
            text = body
            for sign, given in zip("PQ", names):
                text = "".join(given if part == sign else part for part in _words(text))
            if rng.random() < 0.25:
                # Something of its own around it.
                self.function = Function(False, self.function)
                self.scopes.append({})
                for given, kind in zip(names, kinds):
                    self.declare(given, kind)
                extra = self.small()[:1]
                self.scopes.pop()
                self.function = self.function.outer
                if not self.leaves(extra):
                    text = s(extra, text)
            node = s(f"local function {name}({', '.join(names)})\n", [text if isinstance(text, Node) else s(text)], "end\n")
        elif draw < 0.75:
            other = rng.choice(self.made)
            kinds = ["num", "any"][:rng.choice([1, 2])]
            names = [self.name() + str(at) for at in range(len(kinds))]
            self.function = Function(False, self.function)
            self.scopes.append({})
            for given, kind in zip(names, kinds):
                self.declare(given, kind)
            one, two = self.of(other, 1), self.of(other, 0)
            body = rng.choice([lambda: s("return ", one, "\n"), lambda: s("log(", one, ")\nreturn ", two, "\n"),
                lambda: s("local got = ", one, "\nif got then\nreturn got, ", two, "\nend\nreturn 0\n"),
                               lambda: s("if ", self.condition(1), " then\nreturn ", one, "\nend\nreturn ", two, "\n"),
                                   lambda: s(one, "\n", two, "\n")])()
            self.scopes.pop()
            self.function = self.function.outer
            node = s(f"local function {name}({', '.join(names)})\n", [body], "end\n")
        else:
            closure, kinds = self.closure(small=True)
            node = s(closure.parts[0].replace("function(", f"local function {name}(", 1), *closure.parts[1:], "\n")
        self.declare(name, "fn", kinds)
        self.made.append((name, kinds))
        return node

    def of(self, helper, depth):
        """A call of a helper, often with constants."""
        rng = self.rng
        name, kinds = helper
        parts = [self.literal(kind) if rng.random() < self.folded else self.ex(kind, depth) for kind in kinds]
        if parts and rng.random() < 0.06:
            parts.pop()
        elif rng.random() < 0.04:
            parts.append(self.ex("any", 0))
        return e(name, "(", *commas(parts), ")")

    def call(self, d):
        seen = [helper for helper in self.made if self.about(helper[0]) and self.about(helper[0])[0] == "fn"]
        if not seen:
            return super().call(d)
        return self.of(self.rng.choice(seen), d if d < 2 else 1)

    def statement(self):
        rng = self.rng
        if len(self.scopes) > self.most:
            return self.simple()
        if rng.random() < 0.15 and len(self.made) < 9:
            return self.helper()
        if rng.random() < 0.45:
            return rng.choice([
                lambda: s(self.call(1), "\n"), lambda: s("log(", self.call(1), ")\n"),
                    lambda: s("log(", self.call(0), ", ", self.call(0), ")\n"), lambda: s("log((", self.call(1), "))\n"),
                self.several, self.several, lambda: s("if ", self.call(1), " then\n", self.block(1), "end\n"),
                    lambda: s("if ", self.condition(1), " then\n", [s(self.call(1), "\n")], "else\n", [s(self.call(1), "\n")],
                        "end\n"),
                lambda: s("for i = 1, 3 do\n", [s("log(i, ", self.call(1), ")\n")], "end\n"),
                    lambda: s("log({", self.call(0), ", k = ", self.call(0), ", ", self.call(0), "})\n"),
                lambda: s("log(", self.call(1), rng.choice([" == ", " or ", " and ", " ~= "]), self.call(1), ")\n"),
                    lambda: s("log(pcall(function()\n", [s("return ", self.call(1), "\n")], "end))\n"),
                lambda: s("log((function(...)\nreturn select('#', ...)\nend)(", self.call(1), "))\n"),
            ])()
        return super().statement()

    def several(self):
        rng = self.rng
        names = [self.name() for _ in range(rng.choice([1, 1, 1, 2, 3]))]
        node = s("local ", ", ".join(names), " = ", self.call(1), "\n")
        for name in names:
            self.declare(name, "any")
        return node

    def program(self):
        body = [self.helper() for _ in range(self.rng.choice([1, 2, 3, 5]))]
        return s(body, super().program())


class Crowded(Maker):
    """Functions Luau has hardly room for: 255 registers, or 200 variables of which many are gone. The output needs
    blocks of its own, and what does not end where a statement does is no program."""

    def __init__(self, seed):
        super().__init__(seed)
        self.rng = random.Random(f"crowded:{seed}")

    def program(self):
        return self.registers() if self.rng.random() < 0.5 else self.loops()

    def value(self, names):
        """Of numbers and objects alike."""
        rng, one, other = self.rng, self.rng.choice(names), self.rng.choice(names)
        return rng.choice([f"T({one})", f"({one} + {rng.randint(1, 9)})", f"(Num({one}) > 3 and {other} or T(1))",
            f"Num({one})", one, f"{{ {one}, n = {other} }}", f"`{{Num({one})}} {{Num({other})}}`", f'"a" .. Num({one}) .. "b"'])

    def rows(self, names, size, new, most=9):
        """Declarations of so many variables."""
        rng, out = self.rng, []
        while size > 0:
            own = [new() for _ in range(min(size, rng.choice([1, 1, 2, 3, 5, most])))]
            out.append(s("local ", ", ".join(own), " = ", ", ".join(self.value(names) for _ in own), "\n"))
            names += own
            size -= len(own)
            if rng.random() < 0.2:
                out.append(s("log(", ", ".join(rng.choice(names[-12:]) for _ in range(rng.randint(1, 5))), ")\n"))
        return out

    def around(self, names, depth):
        """A long call somewhere in an expression, and about how many registers are taken where it begins."""
        rng, one, other = self.rng, self.rng.choice(names), self.rng.choice(names)
        if not depth:
            return rng.choice([("p0(%s)", 1), ("p1:get(%s)", 2), ("Num(%s)", 1), ("T(%s)", 1)])
        text, more = rng.choice([
            (f"(%s and {one})", 0), (f"({one}.x and %s or {other})", 0), (f"({one} or %s)", 0), (f"(if {one}.x then %s else T(1))", 0),
            (f"(if %s then {one} else true)", 1), ("not %s", 1), (f"({one}.x == %s)", 2), (f"(Num(%s) > Num({one}))", 2),
            (f"(Num({one}) < Num(%s))", 3), (f"({one} + %s)", 1), (f"(2 - Num(%s))", 2), (f'("a" .. Num(%s) .. Num({one}))', 5),
            (f"{{ {one}, %s, n = {other} }}", 3), (f"{{ x = {one}, n = %s }}", 1), (f"p0({one}, %s)", 2), (f"`{{Num({one})}} {{Num(%s)}}`", 5),
            ("(%s)", 0), (f"T({one}, %s, {other})", 2), (f"({one} == nil or %s)", 0)])
        inside, used = self.around(names, depth - 1)
        return text.replace("%s", inside), used + more

    def registers(self):
        """Parameters, loops around and long calls in blocks: at most a few registers are left."""
        rng = self.rng
        count = rng.randint(100, 190)
        names, hidden, around = [f"p{i}" for i in range(count)], 0, []
        for depth in range(rng.choice([0, 0, 1, 1, 2, 3, 5])):
            head, end, registers, own = rng.choice([
                (f"for k{depth} in Iter(1) do\n", "end\n", 5, [f"k{depth}"]),
                (f"for k{depth}, w{depth} in Iter(1) do\n", "end\n", 5, [f"k{depth}", f"w{depth}"]),
                (f"for k{depth} = 1, Num(1) do\n", "end\n", 3, [f"k{depth}"]),
                (f"for k{depth} = 1, 1 do\nk{depth} += 1\n", "end\n", 4, [f"k{depth}"]),
                ("repeat\n", f"until p{depth}\n", 0, [])])
            around.append((head, end))
            names += own
            hidden += registers
        room = 255 - count - hidden - rng.choice([0, 0, 0, 1, 2, 5])
        body = []
        for block in range(rng.randint(1, 5)):
            size = rng.randint(1, max(1, min(40, room - 12)))
            own = [f"b{block}_{i}" for i in range(size)]
            left, rows = iter(own), []
            while some := [name for name, _ in zip(left, range(rng.choice([1, 1, 2, 3])))]:
                rows.append(s("local ", ", ".join(some), " = ", ", ".join(self.value(names) for _ in some), "\n"))
            for _ in range(rng.choice([1, 1, 2])):
                inside, used = self.around(names, rng.randint(0, 3))
                form, more = rng.choice([("%s", 0), ("log(%s)", 1), ("log({ %s }, 1)", 3), ("local q = %s\nlog(q, q)", 0), ("p2.x = %s", 0),
                    ("p3 = %s", 0), ("p2.x += Num(%s)", 1), ("p3 ..= Num(%s)", 2), ("p4, p5 = p1, (%s)", 2), ("p4.x, p5.x = 1, %s", 1),
                    ("if %s then\nlog(1)\nend", 0), ("for i = 1, Num(%s) % 3 do\nlog(i)\nend", 3), ("p3 = p3 or %s", 1)])
                if form == "%s" and not inside.endswith(")"):
                    form, more = "log(%s)", 1
                form, used = form.replace("%s", inside), used + more
                long = max(1, min(240, room - size - used - rng.choice([0, 0, 1, 3])))
                rows.append(s(form.replace("%s", ", ".join(rng.choice(names + own) for _ in range(long))), "\n"))
            rows.append(s("log(", ", ".join(own[-3:]), ")\n"))
            body.append(s("do\n", rows, "end\n"))
        for head, end in reversed(around):
            body = [s(head, body, end)]
        return s(f"local function f({', '.join(f'p{i}' for i in range(count))})\n", body,
            f"end\nlocal list = {{}}\nfor i = 1, {count} do\nlist[i] = New(i)\nend\nlog(pcall(f, unpack(list)))\n")

    def loops(self):
        """More variables than Luau has room for at once, around `repeat` loops and in them, and what their conditions read."""
        rng, count = self.rng, iter(range(100000))
        new = lambda: f"r{next(count)}"

        def loop(outer, depth):
            turns, own, body = new(), [], []
            for _ in range(rng.randint(1, 5)):
                inner = outer + [turns]
                rows = self.rows(inner, rng.randint(8, rng.choice([20, 60, 90])), new)
                body.append(s("do\n", rows, s("log(", ", ".join(rng.choice(inner[-90:]) for _ in range(rng.randint(1, 40))), ")\n"), "end\n"))
            own = outer + [turns]
            body += self.rows(own, rng.randint(1, rng.choice([5, 20, 60])), new)
            if depth and rng.random() < 0.4:
                body.append(loop(own[-6:], depth - 1))
            kept = rng.choice(own[-4:])
            body.append(s(f"Kept[#Kept + 1] = function()\nreturn {kept}\nend\n") if rng.random() < 0.3 else s(f"log({kept})\n"))
            ends = [f"{turns} >= {rng.randint(1, 3)}"] + [f"Num({rng.choice(own[-30:])}) > 5" for _ in range(rng.choice([0, 0, 1, 3]))]
            return s(f"local {turns} = 0\nrepeat\n{turns} += 1\n", body, f"until {' or '.join(ends)}\n")

        names = ["a", "b"]
        body = self.rows(names, rng.randint(5, rng.choice([10, 60, 120])), new)
        kept = [rng.choice(names) for _ in range(rng.randint(10, 100))]
        body += [loop(names[-20:], 2) for _ in range(rng.randint(1, 3))]
        body.append(s("log(", ", ".join(kept), ")\n"))
        return s("Kept = {}\nlog(pcall(function(a, b)\n", body, "end, 2, 5))\nfor _, f in Kept do\nlog(f())\nend\n")


def _words(text):
    """A text cut where a parameter stands: `P` and `Q` as words of their own."""
    out, word = [], ""
    for at, sign in enumerate(text):
        alone = not (at and (text[at - 1].isalnum() or text[at - 1] == "_")) and not (
            at + 1 < len(text) and (text[at + 1].isalnum() or text[at + 1] == "_"))
        if sign in "PQ" and alone:
            out += [word, sign]
            word = ""
        else:
            word += sign
    return out + [word]


# The run: all programs at once

def program(seed, wide=None, crowded=False):
    maker = Crowded(seed) if crowded else (Maker, Dense, Helpers)[seed % 3](seed)
    # One in eight is large: long functions, with all that can meet in them.
    maker.wide = random.Random(f"feature-size:{seed}").choice([1, 1, 1, 1, 1, 2, 4, 10]) if wide is None else wide
    maker.left *= maker.wide
    return maker.program()


def level(seed):
    """-O and -g; small functions are copied at -O2 alone."""
    drawn = random.Random(f"feature-level:{seed}").randrange(9)
    return divmod(drawn if seed % 3 != 2 or seed % 4 == 0 else 6 + drawn % 3, 3)


def write(job):
    path, *drawn = job
    Path(path).write_text(render(program(*drawn)), encoding="latin-1", newline="\n")


FULL = "more variables at once than Luau has room for"


class Batch:
    """Programs from text to the comparison. `levels`: which other levels to compile the output at."""

    def __init__(self, args, folder, levels="--few"):
        self.args, self.folder, self.levels, self.told = args, folder, levels, ""

    def run(self, *command):
        done = subprocess.run([str(part) for part in command], capture_output=True)
        return done.stdout.decode("utf-8", "replace").replace("\r", "")

    def check(self, rows):
        """rows: (name, path of the program, O, g) -> {name: (kind, details)} for all that did not agree."""
        args, folder, found, good = self.args, self.folder, {}, []
        runner = [args.runner, "--flags", args.flags, "--threads", args.threads, "--limit", args.limit]
        source, out = folder / "in", folder / "out"
        for old in (source, out):
            shutil.rmtree(old, ignore_errors=True)
        source.mkdir(parents=True)
        rows = [(*row, folder / f"{row[0]}.luaubc") for row in rows]
        for *_, chunk in rows:
            chunk.unlink(missing_ok=True)
        (folder / "make.tsv").write_text("\n".join(f"{p}\t{o}\t{g}\t{c}" for _, p, o, g, c in rows), newline="\n")
        said = self.run(*runner, "make", folder / "make.tsv")
        wrong = {line.split("\t")[1]: line.split("\t")[2] for line in said.split("\n") if line.startswith("NOCOMPILE")}
        for row in rows:
            if row[4].exists():
                good.append(row)
                (source / f"{row[0]}.lua").write_bytes(b"-- x\n" + base64.b64encode(row[4].read_bytes()))
            else:
                found[row[0]] = ("unusable", wrong.get(str(row[1]), "?"))
        self.run(args.lifter, "decompile-folder", "--key", "1", "--threads", args.threads, source, out)
        pairs = (f"{name}\t{c}\t{out / name}.luau\t{p}\t{o}\t{g}" for name, p, o, g, c in good)
        (folder / "run.tsv").write_text("\n".join(pairs) + "\n", newline="\n")
        ran = self.run(*runner, *([self.levels] if self.levels else []), "run", folder / "run.tsv", HERE / "program_fuzz" / "prelude.luau")
        *lines, last = ran.rstrip().split("\n")
        if not last.startswith("SUM"):
            sys.exit(f"the runner stopped: {ran[-500:]}")
        self.told = last.split("\t")[1]
        for line in lines:
            kind, name, details = line.split("\t", 2)
            found[name] = (kind.lower(), details)
        for name in [name for name, (kind, _) in found.items() if kind == "empty"][:100]:
            alone = subprocess.run([str(args.lifter), str(folder / f"{name}.luaubc")], capture_output=True)
            if alone.returncode:
                found[name] = ("refused", alone.stderr.decode("utf-8", "replace").strip()[:300])
        return found


def reduce(args, tree, at, kind, folder):
    """The program without all that a failure of this kind does not need: many tries at once, larger parts first."""
    folder.mkdir(parents=True, exist_ok=True)
    batch, end = Batch(args, folder, "--all" if kind == "other" else ""), time.time() + args.seconds
    better = True
    while better and time.time() < end:
        better, start = False, 0
        while time.time() < end:
            tries, place, places = [], start, list(nodes(tree))
            while place < len(places) and len(tries) < 48:
                parts, index = places[place]
                tries += [(place, parts, index, put) for put in smaller(parts[index])]
                place += 1
            if not tries:
                break
            rows = []
            for number, (_, parts, index, put) in enumerate(tries):
                before = parts[:]
                parts[index:index + 1] = put
                path = folder / f"{number}.luau"
                path.write_text(render(tree), encoding="latin-1", newline="\n")
                parts[:] = before
                rows.append((str(number), path, *at))
            found = batch.check(rows)
            hits = [n for n in range(len(tries)) if found.get(str(n), ("",))[0] == kind]
            if not hits:
                start = place
                continue
            start, parts, index, put = tries[min(hits, key=lambda n: (folder / f"{n}.luau").stat().st_size)]
            parts[index:index + 1] = put
            better = True
    shutil.rmtree(folder, ignore_errors=True)
    return render(tree)


def main():
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument("--lifter", type=Path, help="the command line decompiler")
    parser.add_argument("--runner", type=Path, help="the program of scripts/program_fuzz")
    parser.add_argument("--work", type=Path)
    parser.add_argument("--start", type=int, default=0)
    parser.add_argument("--seeds", type=int, default=2000)
    parser.add_argument("--wide", type=int, help="how large every program is, 1 to 10; else one in eight is large")
    parser.add_argument("--crowded", action="store_true", help="functions that Luau has hardly room for")
    parser.add_argument("--flags", type=int, default=0, help="1: all flags of Luau on, with its newest bytecode")
    parser.add_argument("--threads", type=int, default=os.cpu_count() or 4)
    parser.add_argument("--limit", type=int, default=20000, help="how many loop turns and calls a program may take")
    parser.add_argument("--reduce", type=int, default=3, help="how many failures of each kind to reduce")
    parser.add_argument("--seconds", type=int, default=60, help="for each of them")
    parser.add_argument("--print", action="store_true", help="only print the program of the first seed")
    args = parser.parse_args()
    if args.print:
        return print(render(program(args.start, args.wide, args.crowded)))
    if not (args.lifter and args.runner and args.work):
        parser.error("--lifter, --runner and --work are needed")
    args.lifter, args.runner, args.work = args.lifter.resolve(), args.runner.resolve(), args.work.resolve()
    began, folder, failures = time.time(), args.work / "batch", args.work / "failures"
    shutil.rmtree(folder, ignore_errors=True)
    folder.mkdir(parents=True)
    seeds = range(args.start, args.start + args.seeds)
    rows = [(str(seed), folder / f"{seed}.luau", *level(seed)) for seed in seeds]
    with concurrent.futures.ProcessPoolExecutor(args.threads) as pool:
        list(pool.map(write, [(str(path), int(name), args.wide, args.crowded) for name, path, *_ in rows], chunksize=20))
    # What just fits at one level may be too much at another.
    batch = Batch(args, folder, "" if args.crowded else "--few")
    found = batch.check(rows)
    counts = collections.Counter(kind for kind, _ in found.values())
    print(f"{args.seeds} programs from {args.start} in {time.time() - began:.0f} s: {batch.told}; {dict(counts)}", flush=True)
    reduced = collections.Counter()
    for name, (kind, details) in found.items():
        # A text that is easy to read may need a register more than the source did.
        if kind == "unusable" or args.crowded and details.endswith(FULL):
            continue
        seed, at = int(name), level(int(name))
        print(f"{kind} {name} -O{at[0]} -g{at[1]}: {details[:300]}", flush=True)
        failures.mkdir(exist_ok=True)
        keep = failures / f"{name}-O{at[0]}g{at[1]}-{kind}"
        shutil.copyfile(folder / f"{name}.luau", f"{keep}.whole.luau")
        reduced[kind] += 1
        if reduced[kind] <= args.reduce:
            small = reduce(args, program(seed, args.wide, args.crowded), at, kind, args.work / "reduce")
            Path(f"{keep}.luau").write_text(small, encoding="latin-1", newline="\n")
            print("  ", f"{keep}.luau", len(small), flush=True)
    return int(bool(reduced))


if __name__ == "__main__":
    sys.exit(main())
