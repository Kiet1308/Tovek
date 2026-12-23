#!/usr/bin/env python3
"""Programs from a grammar, decompiled and run beside their bytecode in the mock world.

``fuzz_roundtrip.py`` puts typed families of statements together and ``mock_fuzz.py``
changes real programs. Here every statement and every expression is drawn by itself,
nested in any other, over a few variables that are used again and again. Each seed
leaves out some rules at random, so the others meet more often (swarm testing).
What none of the others make: any expression as an operand, an argument, a table entry
or a condition of any other; assignments to several places that read each other;
small local functions with several ways out called inside such expressions (Luau -O2
copies them there); closures over the variables of every kind of loop, left by `break`,
`continue` and `return`; metamethods, coroutines and `pcall` that change what is read
around them.

A program is a tree. A failure is reduced on it: statements go, a block takes the
place of its statement, an expression becomes one of its parts or a literal.
The same seed always makes the same program.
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

HERE = Path(__file__).resolve().parent
# An executor compiles at -O1, whatever the input was compiled at.
PROFILES = "000 010 020 101 111 121 202 212 222 201 211 202 212".split()
NAMES = ["a", "b", "c", "x", "y", "i", "v", "item", "count", "list", "result", "self", "state", "_"]
# `{ [key] = 1, <what is no expression>, f() }` where the key may raise: the table is
# there before the rest, and no source puts all results of `f` into one that is.
OPEN_LIST = "an operation that is no statement"
# Names that mean something else where they are not a variable.
TAKEN = ["Emit", "Alpha", "get", "math", "string", "type", "print", "Number", "Cell"]
PLACES = ["Alpha", "Beta.Item", "Gamma.Data.Size", "Delta", "get", "Workspace.Part"]


class Node:
    """A statement or an expression: texts, nodes, and lists of statements."""

    __slots__ = ("sort", "parts")

    def __init__(self, sort, *parts):
        self.sort, self.parts = sort, list(parts)


class Function:
    def __init__(self, varargs, outer=None):
        self.varargs, self.outer, self.loops, self.locals = varargs, outer, 0, 0


class Variable:
    def __init__(self, name, kind, function, parameters=()):
        self.name, self.kind, self.function, self.parameters = name, kind, function, parameters
        # Of a small function: the names of its parameters and its statements.
        self.body = None


class Maker:
    def __init__(self, seed):
        self.rng = rng = random.Random(f"grammar:{seed}")
        self.off = {rule for rule in ("shadow", "meta", "coroutine", "helper", "many", "compound", "choice", "table", "closure",
                                      "vararg", "leave", "while", "generic", "text", "error", "global", "method", "one", "builtin", "twin", "taken", "member", "library",
                                      "idiom")
                    if rng.random() < 0.3}
        self.deep = rng.choice([1, 2, 2, 3, 3, 4])
        self.scopes, self.function, self.left, self.fresh = [{}], Function(True), rng.choice([6, 12, 25, 25, 40, 70]), 0

    # variables

    def on(self, rule, chance=1.0):
        return rule not in self.off and self.rng.random() < chance

    def name(self):
        if len(self.scopes) > 2 and self.on("taken", 0.03):
            return self.rng.choice(TAKEN)
        if self.on("shadow", 0.5):
            return self.rng.choice(NAMES)
        self.fresh += 1
        return self.rng.choice(NAMES[:10]) + str(self.fresh)

    def declare(self, name, kind, parameters=()):
        self.function.locals += 1
        self.scopes[-1][name] = Variable(name, kind, self.function, parameters)

    def visible(self, kind=None):
        seen = {}
        for scope in self.scopes:
            seen.update(scope)
        # Near ones more often: values that are used soon are what gets folded.
        return [v for v in seen.values() if kind is None or v.kind == kind]

    def variable(self, kind):
        found = self.visible(kind)
        if not found:
            return None
        near = found[-3:]
        return self.rng.choice(near if self.rng.random() < 0.6 else found)

    # expressions

    def expression(self, kind="any", depth=None):
        depth = self.deep if depth is None else depth
        rng = self.rng
        found = self.variable(kind)
        if found and rng.random() < (0.75 if depth <= 0 else 0.35):
            return Node("e", found.name)
        if depth <= 0:
            return self.literal(kind)
        if self.on("choice", 0.12):
            return self.choice(kind, depth)
        return getattr(self, "make_" + kind)(depth - 1)

    def literal(self, kind):
        rng = self.rng
        if kind == "any":
            kind = rng.choice(["num", "num", "str", "bool", "nil", "place"])
        return Node("e", {
            "num": lambda: rng.choice(["0", "1", "2", "3", "-1", "0.5", "10", "1e3", "255", "4294967296"]),
            "str": lambda: rng.choice(['"a"', '"b"', '"Name"', '""', '"x y"', '"1"', '"\\n"']),
            "bool": lambda: rng.choice(["true", "false"]),
            "tbl": lambda: "{}",
            "fn": lambda: "print",
            "nil": lambda: "nil",
            "place": lambda: rng.choice(PLACES),
        }[kind]())

    def choice(self, kind, depth):
        rng, depth = self.rng, depth - 1
        draw = rng.random()
        if draw < 0.4:
            parts = ["(if ", self.condition(depth), " then ", self.expression(kind, depth)]
            while rng.random() < 0.25:
                parts += [" elseif ", self.condition(depth), " then ", self.expression(kind, depth)]
            return Node("e", *parts, " else ", self.expression(kind, depth), ")")
        if draw < 0.7:
            return Node("e", "(", self.condition(depth), " and ", self.expression(kind, depth), " or ", self.expression(kind, depth), ")")
        return Node("e", "(", self.expression(kind, depth), rng.choice([" or ", " and "]), self.expression(kind, depth), ")")

    def condition(self, depth):
        return self.expression("any" if self.rng.random() < 0.35 else "bool", depth)

    def make_num(self, depth):
        rng = self.rng
        draw = rng.random()
        if draw < 0.5:
            sign = rng.choice(["+", "-", "*", "+", "-", "/", "%", "//", "^"])
            return Node("e", "(", self.expression("num", depth), f" {sign} ", self.expression("num", depth), ")")
        if draw < 0.6 and "builtin" not in self.off:
            name, count = rng.choice([("math.max", 2), ("math.max", 3), ("math.floor", 1), ("math.abs", 1), ("bit32.band", 2),
                                      ("bit32.lshift", 2), ("math.min", 2), ("math.clamp", 3), ("bit32.bxor", 2), ("math.sign", 1)])
            return Node("e", name, "(", *self.commas([self.expression("num", depth) for _ in range(count)]), ")")
        if draw < 0.7:
            return Node("e", "#", self.expression("tbl", 0))
        if draw < 0.75:
            return Node("e", "(-", self.expression("num", depth), ")")
        if draw < 0.8 and self.function.varargs and "vararg" not in self.off:
            return Node("e", 'select("#", ...)')
        return self.call("num", depth)

    def make_str(self, depth):
        rng = self.rng
        draw = rng.random()
        if "text" in self.off or draw < 0.2:
            return self.literal("str")
        if draw < 0.5:
            parts = [self.expression(rng.choice(["str", "num"]), depth) for _ in range(rng.randint(2, 4))]
            return Node("e", '("" .. ', *self.commas(parts, " .. "), ")")
        if draw < 0.65:
            return Node("e", "`n{", self.expression("num", depth), "} {", self.expression("str", 0), "}`")
        if draw < 0.8:
            return Node("e", "tostring(", self.expression("num", depth), ")")
        if draw < 0.86:
            return Node("e", "(", self.expression("str", depth), "):sub(", self.expression("num", 0), ")")
        if draw < 0.9 and "library" not in self.off:
            return self.library()
        return Node("e", "type(", self.expression("any", depth), ")")

    def library(self):
        """A text that a library function makes."""
        text, number = self.expression("str", 0), self.expression("num", 0)
        return Node("e", *self.rng.choice([
            ['string.format("%s:%d", ', text, ", ", number, " // 1)"],
            ["string.rep(", text, ", 2)"],
            ["(", text, "):upper():lower()"],
            ["table.concat({", number, ", ", text, "}, ", text, ")"],
        ]))

    def make_bool(self, depth):
        rng = self.rng
        draw = rng.random()
        if draw < 0.3:
            sign = rng.choice(["<", "<=", ">", ">=", "==", "~="])
            return Node("e", "(", self.expression("num", depth), f" {sign} ", self.expression("num", depth), ")")
        if draw < 0.45:
            return Node("e", "(", self.expression("any", depth), rng.choice([" == ", " ~= "]), self.expression("any", depth), ")")
        if draw < 0.6:
            return Node("e", "(not ", self.condition(depth), ")")
        if draw < 0.85:
            return Node("e", "(", self.condition(depth), rng.choice([" and ", " or "]), self.expression("bool", depth), ")")
        return self.call("bool", depth)

    def make_tbl(self, depth):
        rng, parts = self.rng, []
        if "table" in self.off:
            return Node("e", "{}")
        if self.on("meta", 0.15):
            return Node("e", "Meta(", self.expression("num", 0), ")")
        for _ in range(rng.choice([0, 1, 2, 3, 3, 5])):
            draw = rng.random()
            if draw < 0.4:
                parts.append(Node("s", self.expression("any", depth), ", "))
            elif draw < 0.8:
                parts.append(Node("s", rng.choice(["x", "y", "k", "Name"]), " = ", self.expression("any", depth), ", "))
            else:
                parts.append(Node("s", "[", self.expression(rng.choice(["num", "str"]), depth), "] = ", self.expression("any", depth), ", "))
        if rng.random() < 0.2:
            parts.append(Node("s", self.open(depth)))
        return Node("e", "{", *parts, "}")

    def make_fn(self, depth):
        return self.closure()[0] if "closure" not in self.off and self.left > 0 else Node("e", "print")

    def make_nil(self, depth):
        return self.literal("nil")

    def make_any(self, depth):
        rng = self.rng
        draw = rng.random()
        if draw < 0.2:
            return self.field(depth)
        if draw < 0.4:
            return self.call("any", depth)
        if draw < 0.5:
            return self.choice("any", depth + 1)
        if draw < 0.55 and self.function.varargs and "vararg" not in self.off:
            return Node("e", rng.choice(["(...)", "(select(2, ...))", "(select(-1, nil, ...))", "{...}", "#{...}"]))
        return self.expression(rng.choice(["num", "num", "str", "bool", "bool", "tbl", "tbl", "fn"]), depth)

    def field(self, depth):
        rng = self.rng
        table = self.expression("tbl", 0)
        if len(table.parts) != 1 or table.parts[0] == "{}":
            table = Node("e", rng.choice(PLACES))
        if rng.random() < 0.6:
            return Node("e", table, "." + rng.choice(["x", "y", "k", "Name"]))
        return Node("e", table, "[", self.expression(rng.choice(["num", "str", "num"]), depth), "]")

    def commas(self, parts, between=", "):
        out = []
        for part in parts:
            out += [between, part]
        return out[1:]

    def arguments(self, kinds, depth):
        parts = [self.expression(kind, depth) for kind in kinds]
        if self.rng.random() < 0.15:
            parts = parts[:-1]
        elif self.rng.random() < 0.15:
            parts.append(self.open(depth))
        return self.commas(parts)

    def open(self, depth):
        """Something that may give several values."""
        if self.function.varargs and self.on("vararg", 0.5):
            return Node("e", "...")
        return self.call("any", depth, bare=True)

    def call(self, kind, depth, bare=False):
        rng = self.rng
        helper = self.variable("fn")
        if helper and rng.random() < 0.6:
            node = Node("e", helper.name, "(", *self.arguments(helper.parameters, depth), ")")
        elif self.on("method", 0.3) and self.variable("tbl"):
            node = Node("e", "Object:step(", *self.arguments(["num"], depth), ")")
        else:
            kinds = rng.choice([[], ["any"], ["any"], ["num"], ["any", "any"], ["any", "num", "any"]])
            who = rng.choice(["Alpha", "Beta.find", "get", "Gamma.isReady", "game:Get", "Event.wait", "Zeta"])
            node = Node("e", who, "(", *self.arguments(kinds, depth), ")")
        if kind == "num":
            return Node("e", "Number(", node, ")")
        if kind == "bool":
            return Node("e", "(", node, " == ", self.expression("any", 0), ")")
        return node if bare or rng.random() < 0.8 else Node("e", "(", node, ")")

    # functions

    def closure(self, name=None, small=False):
        """A function expression and the kinds of its parameters."""
        rng = self.rng
        kinds = [rng.choice(["num", "num", "any", "tbl", "bool"]) for _ in range(rng.choice([0, 1, 1, 2, 2, 3]))]
        varargs = not small and self.on("vararg", 0.25)
        self.function = Function(varargs, self.function)
        self.scopes.append({})
        names = []
        for kind in kinds:
            names.append(self.name())
            self.declare(names[-1], kind)
        # Of two parameters with one name the last is seen.
        head = ", ".join(names + ["..."] * varargs)
        if small:
            body = self.small()
        else:
            body = self.block(rng.choice([1, 2, 3, 4]))
            if rng.random() < 0.6 and not self.leaves(body):
                body.append(self.result())
        self.scopes.pop()
        self.function = self.function.outer
        return Node("e", f"function({head})\n", body, "end"), kinds

    def small(self):
        """What Luau -O2 copies to where it is called."""
        rng, body = self.rng, []
        for _ in range(rng.choice([0, 0, 1, 1, 2])):
            draw = rng.random()
            if draw < 0.35:
                body.append(self.local(1))
            elif draw < 0.6:
                body.append(Node("s", "if ", self.condition(1), " then\n", [self.result(1)], "end\n"))
            else:
                body.append(self.assign(1) or self.event(1))
        if rng.random() < 0.85:
            body.append(self.result(1))
        return body

    def result(self, depth=None):
        rng = self.rng
        draw = rng.random()
        if draw < 0.1:
            return Node("s", "return\n")
        if draw < 0.25:
            return Node("s", "return ", self.open(1), "\n")
        kinds = rng.choice([["any"], ["num"], ["num"], ["bool"], ["any", "any"], ["tbl"]])
        return Node("s", "return ", *self.commas([self.expression(kind, depth) for kind in kinds]), "\n")

    # statements

    def leaves(self, body):
        return bool(body) and str(body[-1].parts[0]).split(" ")[0].strip() in ("return", "break", "continue")

    def block(self, count, before=(), last=None):
        self.scopes.append({})
        for name, kind in before:
            self.declare(name, kind)
        out = []
        for _ in range(count):
            if self.left <= 0 or self.function.locals > 120:
                break
            self.left -= 1
            statement = self.statement()
            if statement is not None:
                out.append(statement)
        if self.on("leave", 0.2 if len(self.scopes) > 2 else 0):
            if self.function.loops and self.rng.random() < 0.8:
                out.append(Node("s", self.rng.choice(["break\n", "continue\n"])))
            else:
                out.append(self.result(1))
        if last:
            # Sees the variables of the block.
            last()
        self.scopes.pop()
        return out or [self.event(1)]

    def idiom(self):
        """What scripts write again and again, with anything in its places."""
        rng = self.rng
        found = [v for v in self.visible() if v.kind not in ("fn",) and v.name != "Object"]
        if not found:
            return None
        x, y = rng.choice(found[-6:]), rng.choice(found[-6:])
        value = lambda kind="any", depth=1: self.expression(kind, depth)
        way = "return\n" if not self.function.loops else rng.choice(["break\n", "continue\n", "return\n"])
        shapes = [
            lambda: ["if not ", x.name, " then\n", x.name, " = ", value(x.kind), "\nend\n"],
            lambda: ["if ", x.name, " then\n", x.name, " = ", value(x.kind), "\nend\n"],
            lambda: [x.name, " = ", x.name, " and ", value(x.kind), " or ", value(x.kind), "\n"],
            lambda: ["if ", self.condition(1), " then\n", x.name, " = true\nelse\n", x.name, " = false\nend\n"],
            lambda: ["if ", self.condition(1), " then\n", x.name, " = ", value(x.kind), "\nelse\n", x.name, " = ", value(x.kind), "\nend\n"],
            lambda: ["if ", self.condition(1), " then\n", [self.event(1)], "Emit(1)\nelse\n", [self.event(1)], "Emit(1)\nend\n"],
            lambda: ["if ", self.condition(1), " then\n", [self.event(1)], "elseif ", self.condition(1), " then\n", [self.event(1)], "else\n", way, "end\n"],
            lambda: ["if ", x.name, " == 1 then\n", [self.event(1)], "elseif ", x.name, " == 2 then\n", [self.event(1)], "elseif ", x.name,
                     ' == "a" then\n', way, "end\n"],
            lambda: ["for _, item in ", value("tbl"), " do\nif item == ", value(), " then\n", y.name, " = item\nbreak\nend\nend\n"]
            if y.kind == "any" else [],
            lambda: ["for i = 1, 3 do\nif i == ", value("num"), " then\ncontinue\nend\n", [self.event(1)], "end\n"],
            lambda: ["Emit(1, ", x.name, ")\nEmit(2, ", x.name, ")\nEmit(3, ", x.name, ")\n"],
            lambda: [x.name, ", ", y.name, " = ", y.name, ", ", x.name, "\n"] if x.kind == y.kind else [],
            lambda: ["Object.k = Object.k or ", value(), "\n"],
            lambda: ["Object[", value("str", 0), "] = Object[", value("str", 0), "] or {}\n"],
            lambda: ["Object.x, ", x.name, " = ", value("num"), ", ", value(x.kind), "\n"],
            lambda: ["do\nlocal old = ", x.name, "\n", x.name, " = ", value(x.kind), "\nEmit(old, ", x.name, ")\nend\n"],
        ]
        parts = rng.choice(shapes)()
        return Node("s", *parts) if parts else None

    def statement(self):
        rng = self.rng
        if self.on("idiom", 0.12):
            return self.idiom() or self.event()
        draw = rng.random()
        if draw < 0.2:
            return self.local()
        if draw < 0.36:
            return self.assign() or self.local()
        if draw < 0.5:
            return self.event()
        if draw < 0.64:
            return self.branch()
        if draw < 0.76:
            return self.loop()
        if draw < 0.86:
            return self.on("twin", 0.5) and self.twin() or self.local_function()
        if draw < 0.89:
            return Node("s", "do\n", self.block(rng.choice([1, 2, 3])), "end\n")
        if draw < 0.92 and "error" not in self.off:
            return self.protected()
        if draw < 0.95 and "coroutine" not in self.off:
            return self.coroutine()
        return self.assign() or self.event()

    def event(self, depth=None):
        rng = self.rng
        kinds = rng.choice([["any"], ["any", "any"], ["num"], ["any", "any", "any"], ["fn"]])
        who = rng.choice(["Emit", "Emit", "Emit", "Signal:Fire", "Log.add", "On.Change:Connect"])
        helper = self.variable("fn")
        if helper and rng.random() < 0.3:
            return Node("s", helper.name, "(", *self.arguments(helper.parameters, depth), ")\n")
        return Node("s", who, "(", *self.arguments(kinds, depth), ")\n")

    def local(self, depth=None):
        rng = self.rng
        kinds = [rng.choice(["num", "num", "any", "tbl", "bool", "str", "any"]) for _ in range(rng.choice([1, 1, 1, 2, 3]) if self.on("many") else 1)]
        names = [self.name() for _ in kinds]
        if rng.random() < 0.08 and "any" in kinds:
            node = Node("s", "local ", ", ".join(names), "\n")
            kinds = ["any"] * len(kinds)
        elif len(kinds) > 1 and rng.random() < 0.4:
            node = Node("s", "local ", ", ".join(names), " = ", self.open(1), "\n")
            kinds = ["any"] * len(kinds)
        else:
            node = Node("s", "local ", ", ".join(names), " = ", *self.commas([self.expression(kind, depth) for kind in kinds]), "\n")
        for name, kind in zip(names, kinds):
            self.declare(name, kind)
        return node

    def target(self):
        """A place to store in and the kind that belongs there."""
        rng = self.rng
        draw = rng.random()
        found = [v for v in self.visible() if v.kind != "fn" and v.name != "Object" or v.kind == "fn" and rng.random() < 0.05]
        if found and draw < 0.6:
            variable = rng.choice(found[-5:] if rng.random() < 0.6 else found)
            return Node("e", variable.name), variable.kind
        if draw < 0.9 and self.variable("tbl"):
            return self.field(1), "any"
        if "global" in self.off:
            return None
        return Node("e", rng.choice(["Total", "Shared.value"])), "any"

    def assign(self, depth=None):
        rng = self.rng
        target = self.target()
        if target is None:
            return None
        place, kind = target
        if self.on("compound", 0.35):
            if kind == "any" and len(place.parts) == 1:
                return Node("s", place, " = ", self.expression("any", depth), "\n")
            if kind in ("num", "any"):
                sign = rng.choice(["+=", "-=", "*=", "/=", "%=", "+=", "//="])
                return Node("s", place, f" {sign} ", self.expression("num", depth), "\n")
            if kind == "str":
                return Node("s", place, " ..= ", self.expression("str", depth), "\n")
        if self.on("many", 0.3):
            others = [other for other in (self.target() for _ in range(rng.choice([1, 1, 2]))) if other]
            all_ = [target, *others]
            if rng.random() < 0.2 and all(kind == "any" for _, kind in all_):
                return Node("s", *self.commas([place for place, _ in all_]), " = ", self.open(1), "\n")
            return Node("s", *self.commas([place for place, _ in all_]), " = ",
                        *self.commas([self.expression(kind, depth) for _, kind in all_]), "\n")
        return Node("s", place, " = ", self.expression(kind, depth), "\n")

    def branch(self):
        rng = self.rng
        parts = ["if ", self.condition(self.deep), " then\n", self.block(rng.choice([1, 1, 2, 3]))]
        while rng.random() < 0.25:
            parts += ["elseif ", self.condition(self.deep), " then\n", self.block(rng.choice([1, 2]))]
        if rng.random() < 0.4:
            parts += ["else\n", self.block(rng.choice([1, 1, 2]))]
        return Node("s", *parts, "end\n")

    def turns(self, before=()):
        self.function.loops += 1
        body = self.block(self.rng.choice([1, 2, 3, 4]), before)
        self.function.loops -= 1
        return body

    def loop(self):
        rng = self.rng
        draw = rng.random()
        if draw < 0.3:
            name = self.name()
            first, last = rng.choice([("1", "3"), ("1", "2"), ("3", "1"), ("0", "1"), ("1", None), (None, "2")])
            first = Node("e", first) if first else self.expression("num", 1)
            last = Node("e", last) if last else Node("e", "math.min(3, ", self.expression("num", 1), ")")
            step = rng.choice([[], [], [], [", 1"], [", -1"], [", 0.5"], [", 2"]])
            if first.parts[0] not in ("0", "1", "3"):
                first = Node("e", "math.max(0, ", first, ")")
            return Node("s", f"for {name} = ", first, ", ", last, *step, " do\n", self.turns([(name, "num")]), "end\n")
        if draw < 0.6 and "generic" not in self.off:
            names = [self.name() for _ in range(rng.choice([1, 2, 2, 2, 3]))]
            table = self.expression("tbl", 1)
            source = rng.choice([
                lambda: [table], lambda: ["pairs(", table, ")"], lambda: ["ipairs(", table, ")"], lambda: ["next, ", table],
                lambda: ["Alpha:GetChildren()"], lambda: ["Iterate(", self.expression("num", 1), ")"], lambda: ["Alpha"],
            ])()
            return Node("s", "for ", ", ".join(names), " in ", *source, " do\n", self.turns([(name, "any") for name in names]), "end\n")
        self.fresh += 1
        name, most = f"n{self.fresh}", rng.choice("1234")
        # The counter goes first, so no `continue` skips it.
        count = Node("s", f"{name} += 1\n")
        if draw < 0.8 and "while" not in self.off:
            test = ["(", f"{name} < {most}"] + ([" and ", self.condition(1)] if rng.random() < 0.6 else []) + [")"]
            if rng.random() < 0.15:
                body = [count, Node("s", f"if {name} > {most} then\nbreak\nend\n"), *self.turns()]
                return Node("s", f"local {name} = 0\nwhile true do\n", body, "end\n")
            return Node("s", f"local {name} = 0\nwhile ", *test, " do\n", [count, *self.turns()], "end\n")
        test = []

        def ask():
            test.extend([f"{name} >= {most}"] + ([" or ", self.condition(1)] if rng.random() < 0.6 else []))

        self.function.loops += 1
        body = self.block(rng.choice([1, 2, 3]), last=ask)
        self.function.loops -= 1
        return Node("s", f"local {name} = 0\nrepeat\n", [count, *body], "until ", *test, "\n")

    def local_function(self):
        rng = self.rng
        name = self.name()
        small = self.on("helper", 0.75)
        closure, kinds = self.closure(name, small)
        table = self.variable("tbl") if self.on("member", 0.2) else None
        if table:
            # `function t.name()`, called through the table.
            member = f"{table.name}.f{len(self.scopes)}"
            self.scopes[-1][member] = Variable(member, "fn", self.function, kinds)
            return Node("s", closure.parts[0].replace("function(", f"function {member}(", 1), *closure.parts[1:], "\n")
        head = closure.parts[0].replace("function(", f"local function {name}(", 1)
        self.declare(name, "fn", kinds)
        if small:
            names = closure.parts[0][len("function("):-2]
            self.scopes[-1][name].body = names.split(", ") if names else [], closure.parts[1]
        if self.on("one", 0.08):
            self.declare(name, "any")
            return Node("s", f"local {name} = ", closure, "\n")
        return Node("s", head, *closure.parts[1:], "\n")

    def twin(self):
        """The code of a small function written out by hand: no copy of the compiler."""
        found = [variable for variable in self.visible("fn") if variable.body]
        if not found:
            return None
        helper = self.rng.choice(found)
        names, body = helper.body
        given = {name: self.expression(kind, self.rng.choice([0, 0, 1])) for name, kind in zip(names, helper.parameters)}
        result = self.name()

        def copy(part):
            if isinstance(part, str):
                return part
            if isinstance(part, list):
                return [copy(inner) for inner in part]
            if part.sort == "e" and len(part.parts) == 1 and part.parts[0] in given and self.rng.random() < 0.95:
                return given[part.parts[0]]
            return Node(part.sort, *[copy(inner) for inner in part.parts])

        def without_returns(statements):
            out = []
            for at, statement in enumerate(statements):
                head = statement.parts[0]
                if isinstance(head, str) and head.startswith("return"):
                    if head == "return ":
                        out.append(Node("s", f"{result} = ", *statement.parts[1:]))
                    return out
                if head == "if " and statement.parts[-1] == "end\n" and any(
                        str(inner.parts[0]).startswith("return") for inner in statement.parts[3]):
                    other = without_returns(statements[at + 1:])
                    out.append(Node("s", *statement.parts[:3], without_returns(statement.parts[3]), "else\n", other, "end\n"))
                    return out
                out.append(statement)
            return out

        written = without_returns(copy(body))
        self.declare(result, "any")
        if len(written) == 1 and isinstance(written[0].parts[0], str) and written[0].parts[0] == f"{result} = ":
            return Node("s", "local ", *written[0].parts)
        return Node("s", f"local {result}\ndo\n", written, "end\n")

    def protected(self):
        rng = self.rng
        self.function = Function(False, self.function)
        body = self.block(rng.choice([1, 2, 3]))
        if rng.random() < 0.5 and not self.leaves(body):
            body.append(Node("s", "error(", self.expression("any", 1), ")\n"))
        self.function = self.function.outer
        names = [self.name(), self.name()]
        node = Node("s", "local ", ", ".join(names), " = Try(function()\n", body, "end)\n")
        for name in names:
            self.declare(name, "any")
        return node

    def coroutine(self):
        rng = self.rng
        self.function = Function(True, self.function)
        body = self.block(rng.choice([1, 2]))
        body.insert(rng.randint(0, len(body) - self.leaves(body)), Node("s", "Emit(coroutine.yield(", self.expression("any", 1), "))\n"))
        self.function = self.function.outer
        name = self.name()
        self.declare(name, "fn", ["any"])
        return Node("s", f"local {name} = coroutine.wrap(function(...)\n", body, "end)\n")

    def program(self):
        rng, body = self.rng, []
        self.scopes[0].update(Object=Variable("Object", "tbl", self.function), Cell=Variable("Cell", "num", self.function))
        body.append(Node("s", HEAD))
        while self.left > 0:
            if rng.random() < 0.5:
                self.left -= 1
                statement = self.statement()
                if statement is not None:
                    body.append(statement)
            else:
                closure = self.closure()[0]
                body.append(Node("s", rng.choice(["On.Start:Connect(", "Shared.run = (", "task.spawn("]), closure, ")\n"))
        if rng.random() < 0.7:
            seen = [Node("s", variable.name, ", ") for variable in self.visible()[-12:]]
            body.append(Node("s", "return {", *seen, "}\n"))
        return Node("s", body)


HEAD = r'''local Cell = 1
local function Number(value)
	return if type(value) == "number" and value == value and math.abs(value) < 1e6 then value else 1
end
local function Meta(size)
	local store = { x = size }
	local function operate(sign)
		return function(left, right)
			Cell += 1
			Emit(sign)
			return Cell
		end
	end
	return setmetatable({}, {
		__index = function(_, key)
			Emit("get", key, Cell)
			Cell += 1
			return store[key]
		end,
		__newindex = function(_, key, value)
			Emit("set", key, value)
			store[key] = value
		end,
		__add = operate("+"), __sub = operate("-"), __mul = operate("*"), __div = operate("/"), __concat = operate(".."),
		__unm = operate("neg"), __len = operate("#"), __call = operate("call"),
		__eq = function() Emit("eq") return true end,
		__lt = function() Emit("lt") return false end,
		__le = function() Emit("le") return true end,
	})
end
-- A message has the line it was raised on, which a decompiled program need not keep.
local function Try(run)
	local fine, message = pcall(run)
	return fine, if type(message) == "string" then (string.gsub(message, "^%w+:%-?%d+: ", "")) else message
end
local function Iterate(size)
	local at = 0
	return function()
		at += 1
		Cell += 1
		if at <= 3 then
			return at, Cell
		end
		return nil
	end
end
local Object = { x = 1, k = 2 }
function Object:step(amount)
	self.k += Number(amount)
	Cell += 1
	return self.k, Cell
end
'''


def render(node, joined=None):
    """The text of a tree; `joined`: what stands for each line end."""
    out = []
    stack = [node]
    while stack:
        part = stack.pop()
        if isinstance(part, str):
            out.append(part)
        else:
            stack.extend(reversed(part.parts if isinstance(part, Node) else part))
    text = "".join(out)
    if joined is not None:
        at = text.index("return self.k, Cell\nend\n") + 24 if "return self.k, Cell\nend\n" in text else 0
        text = text[:at] + text[at:].replace("\n", " ") if joined == " " else text
    return text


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


def reduced(checker, tree, joined, profile, kind, directory, budget):
    """The tree without all that a failure of this kind does not need."""
    def fails(at):
        return checker.check(render(tree, joined), profile, directory / str(at))[0] == kind
    again = True
    while again and budget > 0:
        again = False
        for parts, at in list(nodes(tree)):
            if at >= len(parts) or not isinstance(parts[at], Node):
                continue
            for put in smaller(parts[at]):
                before = parts[:]
                parts[at:at + 1] = put
                budget -= 1
                try:
                    if budget > 0 and fails(0):
                        again = True
                        break
                except subprocess.TimeoutExpired:
                    pass
                parts[:] = before
    return render(tree, joined)


def case(checker, seed):
    args, rng = checker.args, random.Random(f"grammar-profile:{seed}")
    profile, joined = rng.choice(args.profiles.split(",")), rng.choice([None, None, None, " "])
    directory = Path(tempfile.mkdtemp(prefix=f"g{seed}_", dir=args.work))
    try:
        tree = Maker(seed).program()
        text = render(tree, joined)
        try:
            kind, report = checker.check(text, profile, directory)
        except subprocess.TimeoutExpired:
            return seed, profile, "timeout", ""
        if kind in (None, "unusable", "open list"):
            return seed, profile, kind, report
        keep = args.work / "failures" / f"{seed}-{profile}"
        keep.mkdir(parents=True, exist_ok=True)
        (keep / "whole.luau").write_text(text, encoding="utf-8", newline="\n")
        small = reduced(checker, tree, joined, profile, kind, directory, args.reduce) if args.reduce else text
        _, report = checker.check(small, profile, keep)
        (keep / "report.txt").write_text(report or "", encoding="utf-8")
        return seed, profile, kind, report
    finally:
        shutil.rmtree(directory, ignore_errors=True)


def main():
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument("--lifter", type=Path, required=True, help="the command line decompiler")
    parser.add_argument("--compiler", type=Path, required=True, help="luau-compile")
    parser.add_argument("--mock", type=Path, required=True, help="the program of scripts/mock_world")
    parser.add_argument("--profiles", default=",".join(PROFILES), 
                        help="optimization and debug level, and the level to compile the output at: 201 is -O2 -g0, and -O1")
    parser.add_argument("--mock-seeds", default="0,1,2,3")
    parser.add_argument("--seed-start", type=int, default=0)
    parser.add_argument("--seeds", type=int, default=200)
    parser.add_argument("--reduce", type=int, default=400, help="how many smaller programs to try for a failure")
    parser.add_argument("--workers", type=int, default=max(1, (os.cpu_count() or 2) // 3))
    parser.add_argument("--timeout", type=float, default=60)
    parser.add_argument("--work", type=Path, required=True)
    parser.add_argument("--print", action="store_true", help="only print the program of the first seed")
    args = parser.parse_args()
    if args.print:
        print(render(Maker(args.seed_start).program()))
        return 0
    args.work.mkdir(parents=True, exist_ok=True)
    checker, counts, failures, began = Checker(args), collections.Counter(), [], time.time()
    with concurrent.futures.ThreadPoolExecutor(args.workers) as pool:
        for seed, profile, kind, report in pool.map(lambda seed: case(checker, seed), range(args.seed_start, args.seed_start + args.seeds)):
            counts[kind or ("cut" if "CUT" in report else "agreed")] += 1
            if kind not in (None, "unusable", "open list", "timeout"):
                failures.append({"seed": seed, "profile": profile, "kind": kind})
                print(kind, seed, profile, flush=True)
            elif kind == "unusable" and counts[kind] <= 3:
                print("unusable", seed, report.strip()[:200], flush=True)
    (args.work / "report.json").write_text(json.dumps({"counts": counts, "failures": failures}, indent=1), encoding="utf-8")
    print(f"{args.seeds} programs in {time.time() - began:.0f} s: {dict(counts)}")
    return 1 if failures else 0


if __name__ == "__main__":
    sys.exit(main())
