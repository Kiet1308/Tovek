"""Binding-aware source metrics using JSON from the pinned official luau-ast CLI.

Scores describe syntax, never runtime equivalence. Binding matches require a
one-to-one alignment of EVERY declaration/reference occurrence on both sides;
partial or conflicting matches remain unaligned and in the coverage denominator.
"""
from __future__ import annotations

import collections
import contextlib
import difflib
import json
import os
import pathlib
import subprocess
import tempfile


TRIVIA = {"location", "varargLocation", "functionDepth", "debugname", "hasEnd",
          "hasThen", "hasDo", "hasIn", "indexLocation", "opPosition", "argLocation",
          "nameLocation", "prefixLocation"}
TYPE_FIELDS = {"luauType", "annotation", "returnAnnotation", "varargAnnotation",
               "generics", "genericPacks"}
TYPE_STATEMENTS = {"AstStatTypeAlias", "AstStatTypeFunction", "AstStatDeclareFunction",
                   "AstStatDeclareGlobal", "AstStatDeclareExternType"}
# Parentheses around these only group; they never truncate results or change
# evaluation, so the style-normalized model ignores them.
ATOMS = {"AstExprConstantNil", "AstExprConstantBool", "AstExprConstantNumber",
         "AstExprConstantString", "AstExprLocal", "AstExprGlobal"}
STYLE_MODEL = "if-expression+compound-assignment+atom-group-v1"


def parse_ast(executable, source, timeout=30):
    path = pathlib.Path(source)
    with contextlib.ExitStack() as stack:
        # The pinned Windows CLI uses narrow file APIs. Preserve the exact bytes
        # under a short ASCII filename when a Unicode/long path cannot be read.
        if os.name == "nt" and (not str(path.resolve()).isascii() or len(str(path.resolve())) > 230):
            temporary = pathlib.Path(stack.enter_context(tempfile.TemporaryDirectory(prefix="tovek_ast_")))
            staged = temporary / "input.luau"
            staged.write_bytes(path.read_bytes())
            path = staged
        result = subprocess.run([str(executable), str(path)], capture_output=True, timeout=timeout)
    if result.returncode:
        raise ValueError(result.stderr.decode(errors="replace")[:2000])
    # The pinned CLI writes string-constant bytes directly, including non-UTF-8
    # bytes. Preserve those as distinct surrogate escapes instead of replacing
    # them (which would conflate, for example, \xff and \xfe constants).
    return json.loads(result.stdout.decode("utf-8", errors="surrogateescape"))["root"]


def conditional_count(value):
    if isinstance(value, dict):
        return int(value.get("type") == "AstExprIfElse") + sum(conditional_count(v) for v in value.values())
    if isinstance(value, list):
        return sum(conditional_count(v) for v in value)
    return 0


def canonicalize(root, *, statement_style=False, compound_style=False):
    """`statement_style` writes a single-target if-expression initializer as
    branch statements; `compound_style` additionally writes `x op= e` as
    `x = x op e`, any single-target if-expression assignment (with `elseif`
    arms) as statements, and drops parentheses around atoms. Both spellings of
    each pair compile to the same bytecode for the targets a decompiler emits."""
    bindings, names, types = {}, {}, []

    def if_statement(target, expr):
        # `target = if c then a elseif d then b else e` as branch statements.
        def arm(value):
            return {"type": "AstStatBlock", "body": [{"type": "AstStatAssign",
                    "vars": [target()], "values": [normalize(value)]}]}
        false_expr = expr["falseExpr"]
        if false_expr.get("type") == "AstExprIfElse":
            else_body = if_statement(target, false_expr)
        else:
            else_body = arm(false_expr)
        return {"type": "AstStatIf", "condition": normalize(expr["condition"]),
                "thenbody": arm(expr["trueExpr"]), "elsebody": else_body}

    def normalize(value):
        if isinstance(value, list):
            result = []
            for item in value:
                item = normalize(item)
                if item is not None:
                    result.append(item)
            return result
        if not isinstance(value, dict):
            return value
        kind = value.get("type")
        if kind in TYPE_STATEMENTS or (kind and (kind.startswith("AstType") or kind.startswith("AstGeneric"))):
            types.append(strip_locations(value))
            return None
        if kind in ("AstExprTypeAssertion", "AstExprInstantiate"):
            for key in TYPE_FIELDS:
                if value.get(key) is not None:
                    types.append(strip_locations(value[key]))
            return normalize(value["expr"])
        if kind == "AstLocal":
            # All references serialize the AstLocal's DECLARATION location, not
            # their own use-site location. Shadowing creates a different key.
            key = (value["name"], value["location"])
            index = bindings.setdefault(key, len(bindings))
            names[index] = value["name"]
            if value.get("luauType") is not None:
                types.append(strip_locations(value["luauType"]))
            return {"type": "Binding", "id": index}
        if compound_style and kind == "AstStatCompoundAssign":
            return {"type": "AstStatAssign", "vars": [normalize(value["var"])],
                    "values": [{"type": "AstExprBinary", "op": value["op"],
                                "left": normalize(value["var"]), "right": normalize(value["value"])}]}
        if compound_style and kind == "AstExprGroup" and value["expr"].get("type") in ATOMS:
            return normalize(value["expr"])
        if (compound_style and kind == "AstStatAssign" and len(value["vars"]) == len(value["values"]) == 1
                and value["values"][0].get("type") == "AstExprIfElse"):
            return if_statement(lambda: normalize(value["vars"][0]), value["values"][0])
        if kind == "AstStatBlock":
            body = []
            for statement in value["body"]:
                if statement_style and statement.get("type") == "AstStatLocal" \
                        and len(statement["vars"]) == len(statement["values"]) == 1 \
                        and statement["values"][0].get("type") == "AstExprIfElse":
                    # A single local initializer and each branch assignment both
                    # truncate to one result. Binding identity preserves outer
                    # references in the initializer; no arity-changing ungrouping.
                    expr = statement["values"][0]
                    binding = normalize(statement["vars"][0])
                    body.append({"type": "AstStatLocal", "vars": [binding], "values": []})
                    if compound_style:
                        body.append(if_statement(lambda: {"type": "AstExprLocal", "local": binding}, expr))
                        continue
                    branches = {}
                    for arm, key in (("thenbody", "trueExpr"), ("elsebody", "falseExpr")):
                        branches[arm] = {"type": "AstStatBlock", "body": [{"type": "AstStatAssign",
                            "vars": [{"type": "AstExprLocal", "local": binding}],
                            "values": [normalize(expr[key])]}]}
                    body.append({"type": "AstStatIf", "condition": normalize(expr["condition"]), **branches})
                else:
                    item = normalize(statement)
                    if item is not None:
                        body.append(item)
            return {"type": kind, "body": body}
        result = {}
        for key, item in value.items():
            if key in TRIVIA:
                continue
            if key in TYPE_FIELDS:
                if item:
                    types.append(strip_locations(item))
                continue
            # Native/checked attributes affect execution; keep them separately
            # from erased type annotations in the structural representation.
            result[key] = normalize(item)
        return result

    normalized = normalize(root)
    return normalized, names, types


def strip_locations(value):
    if isinstance(value, list):
        return [strip_locations(v) for v in value]
    if isinstance(value, dict):
        return {k: strip_locations(v) for k, v in value.items() if k not in TRIVIA}
    return value


def tokens(value, out=None):
    if out is None:
        out = []
    if isinstance(value, dict):
        if value.get("type") == "Binding":
            out.append(("binding", value["id"]))
        else:
            out.append(("node", value.get("type", "record")))
            for key in sorted(k for k in value if k != "type"):
                out.append(("key", key))
                tokens(value[key], out)
            out.append(("end", "node"))
    elif isinstance(value, list):
        out.append(("list", "begin"))
        for item in value:
            tokens(item, out)
        out.append(("end", "list"))
    else:
        out.append((type(value).__name__, json.dumps(value, sort_keys=True)))
    return out


def compare_ast(source, output, *, token_pair_budget=4_000_000):
    left, left_names, left_types = canonicalize(source)
    right, right_names, right_types = canonicalize(output)
    a, b = tokens(left), tokens(right)
    if len(a) * len(b) > token_pair_budget:
        return {"model": "luau-ast-binding-v2", "status": "unknown", "reason": "alignment token-pair budget",
                "source_bindings": len(left_names), "output_bindings": len(right_names)}
    raw = difflib.SequenceMatcher(None, a, b, autojunk=False).ratio()
    # Align structure without spelling or arbitrary binding numbering, then
    # demand consistent, complete binding-graph correspondence.
    erase = lambda seq: [(kind, "*" if kind == "binding" else val) for kind, val in seq]
    alignment = difflib.SequenceMatcher(None, erase(a), erase(b), autojunk=False)
    pairs = collections.Counter()
    for block in alignment.get_matching_blocks():
        for i, j in zip(range(block.a, block.a + block.size), range(block.b, block.b + block.size)):
            if a[i][0] == b[j][0] == "binding":
                pairs[a[i][1], b[j][1]] += 1
    counts_a = collections.Counter(v for k, v in a if k == "binding")
    counts_b = collections.Counter(v for k, v in b if k == "binding")
    aligned = [{"source_binding": i, "output_binding": j, "source_name": left_names[i],
                "output_name": right_names[j], "exact_name": left_names[i] == right_names[j],
                "occurrences": count}
               for (i, j), count in sorted(pairs.items()) if counts_a[i] == counts_b[j] == count]
    exact = sum(row["exact_name"] for row in aligned)
    style_a = tokens(canonicalize(source, statement_style=True)[0])
    style_b = tokens(canonicalize(output, statement_style=True)[0])
    normalized_a = tokens(canonicalize(source, statement_style=True, compound_style=True)[0])
    normalized_b = tokens(canonicalize(output, statement_style=True, compound_style=True)[0])

    return {"model": "luau-ast-binding-v2", "status": "measured", "raw_structural_ratio": raw,
            "statement_initializer_normalized_ratio": difflib.SequenceMatcher(None, style_a, style_b, autojunk=False).ratio(),
            "style_normalization": "single-local-if-initializer-v1",
            "style_normalized_ratio": difflib.SequenceMatcher(None, normalized_a, normalized_b, autojunk=False).ratio(),
            "style_normalized_model": STYLE_MODEL,
            "source_conditional_expressions": conditional_count(source),
            "output_conditional_expressions": conditional_count(output),
            "source_bindings": len(left_names), "output_bindings": len(right_names),
            "aligned_bindings": len(aligned), "exact_names": exact,
            "alignment_coverage": len(aligned) / len(left_names) if left_names else None,
            "exact_name_precision_on_aligned": exact / len(aligned) if aligned else None,
            "exact_name_recovery_lower_bound": exact / len(left_names) if left_names else None,
            "bindings": aligned,
            "type_syntax_equal": left_types == right_types}


def outline(root):
    """(tokens, variable names) of a syntax tree, style normalized: one token
    for each node with its place in its parent and its operator, constant or
    field name. A variable is `("binding", place, number)`."""
    tree, names, _ = canonicalize(root, statement_style=True, compound_style=True)
    out = []

    def visit(value, place):
        if isinstance(value, list):
            for item in value:
                visit(item, place)
            return
        kind = value["type"]
        if kind == "AstExprLocal":
            return visit(value["local"], place)
        if kind == "Binding":
            out.append(("binding", place, value["id"]))
            return
        inner = {key: item for key, item in sorted(value.items()) if key != "type"}
        out.append((kind, place, *(json.dumps(item) for item in inner.values() if not isinstance(item, (dict, list)))))
        for key, item in inner.items():
            if isinstance(item, dict) or isinstance(item, list) and all(isinstance(part, dict) for part in item):
                visit(item, key)
            elif isinstance(item, list):  # the texts of an interpolated string
                out.append((key, json.dumps(item)))
        if kind in ("AstStatBlock", "AstExprCall", "AstExprTable"):
            out.append(("end", kind))

    visit(tree, "")
    return out, names


def common_subsequence(a, b):
    """The index pairs of a longest common subsequence. Bit j of a row (a big
    integer) is 0 where the subsequence grows with b[j] (Hyyro 2004): 100,000
    against 100,000 tokens takes seconds. Every `step`-th row is kept, and the
    walk back computes the rows between again."""
    wanted, places = set(a), collections.defaultdict(lambda: bytearray(len(b) // 8 + 1))
    for j, token in enumerate(b):
        if token in wanted:
            places[token][j >> 3] |= 1 << (j & 7)
    masks = {token: int.from_bytes(bits, "little") for token, bits in places.items()}
    full, step = (1 << len(b)) - 1, max(1, int(len(a) ** 0.5))

    def rows(start, row):
        for token in a[start:start + step]:
            hit = row & masks.get(token, 0)
            row = ((row + hit) | (row - hit)) & full
            yield row

    marks = [full]
    for start in range(0, len(a), step):
        for row in rows(start, marks[-1]):
            pass
        marks.append(row)
    pairs, j = [], len(b)
    for block in reversed(range(len(marks) - 1)):
        kept = [marks[block], *rows(block * step, marks[block])]
        i = len(kept) - 1
        while i and j:
            if kept[i] >> (j - 1) & 1:
                j -= 1
            elif not kept[i - 1] >> (j - 1) & 1:
                i -= 1
            else:
                i, j = i - 1, j - 1
                pairs.append((block * step + i, j))
    return pairs[::-1]


def spelled(tokens, names):
    """{variable: name}, without case and underscores: `_Types` is `Types`.
    A variable nobody reads may be called `_` and is left out then."""
    places = collections.Counter(token[2] for token in tokens if token[0] == "binding")
    return {number: name.lower().replace("_", "") for number, name in names.items() if name != "_" or places[number] > 1}


def likeness(source, output):
    """How alike two syntax trees are, each 0..1:
    * `struct`: the share of tokens both have in the same order. A variable
      counts where it stands for the same variable all along.
    * `names`: F1 of equal names. Each variable of the output is paired with
      the source variable it shares most places with, one to one. None for a
      source without variables.
    * `paired`: the share of source variables that found a partner."""
    (a, a_names), (b, b_names) = outline(source), outline(output)
    plain = lambda tokens: [token[:2] if token[0] == "binding" else token for token in tokens]
    matched = [(a[i], b[j]) for i, j in common_subsequence(plain(a), plain(b))]
    uses = collections.Counter((x[2], y[2]) for x, y in matched if x[0] == "binding")
    partner, taken = {}, set()
    for (i, j), _ in sorted(uses.items(), key=lambda item: (-item[1], item[0])):
        if i not in partner and j not in taken:
            partner[i] = j
            taken.add(j)
    same = sum(x[0] != "binding" or partner.get(x[2]) == y[2] for x, y in matched)
    wanted, given = spelled(a, a_names), spelled(b, b_names)
    equal = sum(i in wanted and wanted[i] == given.get(j) for i, j in partner.items())
    return dict(struct=2 * same / (len(a) + len(b)),
                names=2 * equal / (len(wanted) + len(given)) if wanted else None,
                paired=len(partner) / len(a_names) if a_names else None)
