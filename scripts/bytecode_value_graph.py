"""Relational proof of private register copies in two aligned Luau CFGs.

A slot on either side belongs to a class of definitely equal values. Joins
intersect the two equivalence relations. Effectful steps must agree on
their complete operands, and give matching results fresh shared classes.
A branch and its negation with exchanged edges are one step, and one side may
hold several copies of a tail the other shares.
Only MOVE, LOADNIL and JUMP can be traversed independently. This proof excludes
reference cells, external main upvalues, debug inspection, GC timing and
resource limits. Ambiguous open packs still require exact storage.
"""
from __future__ import annotations

from collections import deque
from typing import NamedTuple

from bytecode_graph import Graph, Unknown


MODEL = "luau-private-value-relation-v2"
NIL = -1
NEGATED = {"JUMPIFNOT": "JUMPIF", "JUMPIFNOTEQ": "JUMPIFEQ", "JUMPIFNOTLE": "JUMPIFLE", "JUMPIFNOTLT": "JUMPIFLT"}


class Step(NamedTuple):
    shape: tuple
    reads: tuple
    # The successful edge of a FASTCALL and the loop edge of FORGLOOP
    # define additional registers. Each edge has its own ordered transfer.
    transfers: tuple


def describe(name, operands, edges, fact, registers, spend):
    reads, writes, kills, edge_writes, _, open_read, edge_kills, _ = fact
    if open_read is not None:
        raise Unknown("unpaired open input")
    output_slot = 0
    if name == "CALL":
        output_slot = 3
    elif name == "GETVARARGS" or name.startswith("FOR"):
        output_slot = 1
    elif name.startswith("FASTCALL"):
        output_slot = 4
    outputs = writes | edge_writes.get(0, set())
    inputs, results = [], []

    def describe_operand(value, output):
        spend()
        if type(value) is not tuple:
            return value
        if (len(value) == 2 and value[0] in ("register", "parameter", "temporary")
                and type(value[1]) is int):
            register = registers[value]
            if output:
                results.append(register)
                return ("result",)
            # The VM stores its new closure before reading the capture words.
            if name in ("NEWCLOSURE", "DUPCLOSURE") and register in writes:
                return ("self",)
            inputs.append(register)
            return ("input",)
        return tuple(describe_operand(item, output) for item in value)

    shape = tuple(describe_operand(item, i == output_slot and bool(outputs))
                  for i, item in enumerate(operands))
    if set(inputs) != reads or results != sorted(outputs):
        raise Unknown("unmodeled register roles in " + name)
    if name.startswith("FASTCALL") or name.startswith("NAMECALL"):
        # Native builtins may use an argument slot as the output buffer.
        positions = {r: i for i, r in enumerate(results)}
        shape += (tuple(positions.get(r) for r in inputs),)
    if name == "CONCAT":
        # luaV_concat reduces the input range in place.
        kills = kills | reads
    if name == "FORGLOOP":
        # Both iterator paths can change the hidden iteration index.
        writes = writes | {inputs[2]}
    transfers = []
    for edge in range(len(edges)):
        clobber = kills | edge_kills.get(edge, set())
        defined = writes | edge_writes.get(edge, set())
        spend(len(clobber) + len(defined))
        transfers.append((tuple(clobber), tuple(sorted(defined))))
    return Step(shape, tuple(inputs), tuple(transfers))


class ValueGraph(Graph):
    """Reuse the validator and immediate pack pairing before extracting roles."""

    def __init__(self, chunk, budget):
        super().__init__(chunk, budget, private_copies=True)
        self._adjacent_packs = True

    def function(self, proto):
        if self.exact_storage:
            raise Unknown("nonprivate register context")
        return super().function(proto)

    def private_copy_graph(self, nodes, facts, pcs, code, registers, parameters):
        original = {label: slot for slot, label in registers.items()}
        steps = []
        for (name, operands, edges), fact in zip(nodes, facts, strict=True):
            if name in NEGATED:
                name, edges = NEGATED[name], edges[::-1]
            elif name.startswith("JUMPXEQK") and operands[2]:
                operands, edges = (*operands[:2], False), edges[::-1]
            steps.append((name, describe(name, operands, edges, fact, original, self.spend), edges))
        return steps


def intersect(previous, arriving):
    """Classes survive exactly when both partitions equate the same slots."""
    classes = {}

    def label(a, b):
        if a is None or b is None:
            return None
        if a == b == NIL:
            return NIL
        return classes.setdefault((a, b), len(classes))

    return tuple(label(a, b) for a, b in zip(previous, arriving, strict=True))


def advance(nodes, pc, values, spend):
    """Follow a finite segment of private transfers until the next paired step."""
    seen = set()
    while nodes[pc][0] in ("MOVE", "LOADNIL", "JUMP", "JUMPX"):
        spend()
        if pc in seen:
            raise Unknown("copy-only cycle")
        seen.add(pc)
        name, step, (pc,) = nodes[pc]
        if name in ("JUMP", "JUMPX"):
            continue
        _, (dest,) = step.transfers[0]
        values[dest] = NIL if name == "LOADNIL" else values[step.reads[0]]
        if values[dest] is None:
            raise Unknown("copy from invalidated slot")
    return pc


def transfer(step, edge, values, fresh):
    kills, writes = step.transfers[edge]
    after = list(values)
    for slot in kills:
        after[slot] = None
    for i, slot in enumerate(writes):
        after[slot] = fresh + i
    return after


def relate(left, right, params, left_size, right_size, spend, stats):
    """Find an inductive value relation at each pair of observable instructions."""
    width = left_size + right_size
    states = {}
    pending, queued = deque(), set()

    def enqueue(i, j, a, b):
        spend(1 + (width + 15) // 16)
        i = advance(left, i, a, spend)
        j = advance(right, j, b, spend)
        key = i, j
        values = tuple(a + b)
        previous = states.get(key)
        joined = intersect(values if previous is None else previous, values)
        if previous != joined:
            if previous is not None:
                stats["refinements"] += 1
            states[key] = joined
            if key not in queued:
                pending.append(key)
                queued.add(key)

    enqueue(0, 0, list(range(params)) + [None] * (left_size - params),
            list(range(params)) + [None] * (right_size - params))
    while pending:
        spend()
        key = i, j = pending.popleft()
        queued.remove(key)
        x, p, targets = left[i]
        y, q, others = right[j]
        if x != y or p.shape != q.shape or len(targets) != len(others):
            raise Unknown(f"observable steps differ at {i}/{j} ({x}/{y})")
        values = states[key]
        a, b = values[:left_size], values[left_size:]
        spend(len(p.reads))
        if len(p.reads) != len(q.reads) or any(
                a[r] is None or a[r] != b[s] for r, s in zip(p.reads, q.reads)):
            raise Unknown(f"unmatched {x} input at {i}/{j}")
        for edge, (u, v) in enumerate(zip(targets, others)):
            if len(p.transfers[edge][1]) != len(q.transfers[edge][1]):
                raise Unknown("incompatible result arity")
            # Canonical input labels are strictly below width. Reusing the
            # opcode index as a result label would conflate loop iterations.
            enqueue(u, v, transfer(p, edge, a, width), transfer(q, edge, b, width))
    stats["aligned_steps"] += len(states)


def compare_value_graph(original, rebuilt, *, budget=20000):
    stats = dict(aligned_steps=0, refinements=0, exact_functions=0)
    try:
        a, b = ValueGraph(original, budget), ValueGraph(rebuilt, budget)
        left, _ = a.build()
        right, _ = b.build()
        if len(left) != len(right):
            raise Unknown("different prototype count")
        for i, (x, y) in enumerate(zip(left, right)):
            if x[:3] != y[:3]:
                raise Unknown(f"signature differs in prototype {i}")
            if x[3] is not None or y[3] is not None:
                if x != y:
                    raise Unknown(f"unpaired open pack in prototype {i}")
                stats["exact_functions"] += 1
                continue
            left_size = original.protos[a.originals[i]].max_stack
            right_size = rebuilt.protos[b.originals[i]].max_stack
            try:
                relate(x[-1], y[-1], x[0], left_size, right_size, a.spend, stats)
            except Unknown as error:
                return dict(model=MODEL, status="unknown", reason=str(error),
                            prototype=i, original_proto=a.originals[i], rebuilt_proto=b.originals[i])
    except (Unknown, RecursionError) as error:
        return dict(model=MODEL, status="unknown", reason=str(error) or "recursion budget")
    return dict(model=MODEL, status="proved", summary=stats)
