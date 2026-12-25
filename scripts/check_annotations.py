#!/usr/bin/env python3
"""Compile outputs with and without the types they carry and compare the code.

A type that is written may tell a reader something and must not tell the
compiler anything: at -O2 Luau turns `2 * x` round once it knows that `x` is a
number, and an object with a `__mul` of its own would notice. Only `any` is there
for the compiler: Luau goes by what a variable is declared with, and that keeps it
from guessing. It stays in both.

Takes the output folders `semantic_roundtrip.py --keep` leaves, whose names say
at which -O and -g the input was compiled: `NAME__O2g0.luau`.
"""
import argparse
import concurrent.futures
import json
import pathlib
import re
import subprocess
import sys
import tempfile

from bytecode_roundtrip import const_repr, parse_chunk
from semantic_roundtrip import compile_bytecode


def annotations(node):
    """Where each type of a parameter or a result ends, and where it begins at the latest."""
    if isinstance(node, dict):
        for key in ("luauType", "returnAnnotation"):
            if isinstance(node.get(key), dict) and node[key].get("name") != "any":
                yield tuple(tuple(map(int, at.split(","))) for at in node[key]["location"].split(" - "))
        node = list(node.values())
    if isinstance(node, list):
        for child in node:
            yield from annotations(child)


def without_types(args, source):
    """The text with blanks for its types, so that every line and column stays, and how many there were."""
    tree = subprocess.run([args.ast, str(source)], capture_output=True, timeout=60, check=True).stdout
    text = source.read_bytes()
    starts = [0, *(at.end() for at in re.finditer(b"\n", text))]
    found = set(annotations(json.loads(tree.decode(errors="replace"), strict=False)["root"]))
    for (line, column), (last, end) in found:
        first = text.rindex(b":", 0, starts[line] + column)
        end += starts[last]
        text = text[:first] + re.sub(rb"[^\n]", b" ", text[first:end]) + text[end:]
    return text, len(found)


def code(raw):
    chunk = parse_chunk(raw, 1)
    return [(proto.insns, [const_repr(chunk, proto, at) for at in range(len(proto.constants))], proto.children,
             proto.num_params, proto.num_upvalues, proto.max_stack) for proto in chunk.protos]


def check(args, source, opt, debug):
    """How many types an output has, and whether its code is another without them."""
    with tempfile.TemporaryDirectory() as work:
        plain = pathlib.Path(work, "plain.luau")
        text, count = without_types(args, source)
        plain.write_bytes(text)
        codes = [code(compile_bytecode(args, path, opt, debug)) for path in (source, plain)]
    return count, codes[0] != codes[1]


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument("--compiler", required=True, help="luau-compile executable")
    parser.add_argument("--ast", required=True, help="luau-ast executable")
    parser.add_argument("--bytecode-version", type=int, choices=(9, 12, 14), default=14)
    parser.add_argument("--workers", type=int, default=4)
    parser.add_argument("outputs", nargs="+", type=pathlib.Path)
    args = parser.parse_args()

    with tempfile.TemporaryDirectory() as work:
        wrong = pathlib.Path(work, "wrong.luau")
        wrong.write_text("return function(x: number) return 2 * x end", encoding="utf-8")
        if check(args, wrong, 2, 0) != (1, True):
            raise SystemExit("a type that changes the code is not noticed")
        wrong.write_text("return function(f) local x: any = 1 x = f() return 2 * x end", encoding="utf-8")
        if check(args, wrong, 2, 0) != (0, False):
            raise SystemExit("`any` is taken for a type")

    level = re.compile(r"__O(\d)(?:g(\d))?$")
    sources = [(path, *map(int, (found[1], found[2] or 1))) for root in args.outputs for path in sorted(root.rglob("*.luau"))
               if (found := level.search(path.stem))]
    with concurrent.futures.ThreadPoolExecutor(args.workers) as pool:
        rows = list(pool.map(lambda source: check(args, *source), sources))
    for (path, *_), (_, changed) in zip(sources, rows):
        if changed:
            print(f"[FAILED] {path}: its types change the code")
    typed = sum(count for count, _ in rows)
    print(f"annotations: {typed} types in {len(rows)} outputs, {sum(changed for _, changed in rows)} change the code")
    return int(not typed or any(changed for _, changed in rows))


if __name__ == "__main__":
    sys.exit(main())
