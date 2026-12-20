"""`{["x"] = v}` and `{x = v}` as the one table they make.

Luau builds the first from NEWTABLE and a store per key, the second from a
DUPTABLE whose template has the keys, and the same stores. Both leave the same
nodes in the same order when the hash part is the size of the keys and every
key is stored once, in order, before anything else can see the table.
"""
from __future__ import annotations

import copy

A_ONLY = set('LOADNIL LOADB LOADN LOADK LOADKX GETGLOBAL SETGLOBAL GETUPVAL SETUPVAL GETIMPORT NEWTABLE DUPTABLE '
             'JUMPIF JUMPIFNOT JUMPXEQKNIL JUMPXEQKB JUMPXEQKN JUMPXEQKS'.split())
A_B = set('MOVE GETTABLEKS SETTABLEKS GETTABLEN SETTABLEN NOT MINUS LENGTH '
          'ADDK SUBK MULK DIVK MODK POWK IDIVK ANDK ORK'.split())
A_B_C = set('GETTABLE SETTABLE ADD SUB MUL DIV MOD POW IDIV AND OR'.split())
A_AUX = set('JUMPIFEQ JUMPIFLE JUMPIFLT JUMPIFNOTEQ JUMPIFNOTLE JUMPIFNOTLT'.split())
FASTCALLS = {'FASTCALL1', 'FASTCALL2', 'FASTCALL2K', 'FASTCALL3'}
# These clear or read every register from A on, so A is above a live table.
FROM_A = {'CALL', 'GETVARARGS'}


def touches(name, a, b, c, aux, table):
    """Whether an instruction names the register `table`; None if unknown."""
    if name in A_ONLY:
        return a == table
    if name in A_B:
        return table in (a, b)
    if name in A_B_C:
        return table in (a, b, c)
    if name in A_AUX:
        return table in (a, aux)
    if name in ('SUBRK', 'DIVRK'):
        return table in (a, c)
    if name == 'CONCAT':
        return a == table or b <= table <= c
    if name == 'NAMECALL':
        return table in (a, a + 1, b)
    if name in FROM_A:
        return a <= table
    if name in FASTCALLS:
        return table in (b, *({'FASTCALL2': (aux,), 'FASTCALL3': (aux & 255, aux >> 8 & 255)}.get(name, ())))
    if name in ('NOP', 'JUMP'):
        return False
    return None


def jump(name, pc, c, d):
    """The other instruction control can go to, if any."""
    if name.startswith('FASTCALL'):
        return pc + c + 2
    return pc + 1 + d if name.startswith('JUMP') else None


def template(chunk, proto, at, names, targets):
    """The keys stored into the table the instruction at `at` makes."""
    start, _, table, size = proto.insns[at][:4]
    keys, last, pending = [], start, 0
    loaded = {}
    for row in proto.insns[at + 1:]:
        pc, op, a, b, c, d, _, aux = row
        name = names[op]
        # Without optimizations the key has a register.
        key = aux if name == 'SETTABLEKS' else loaded.get(c) if name == 'SETTABLE' else None
        if (key is not None and b == table and a != table and key < len(proto.constants)
                and proto.constants[key][0] == 'str' and key not in keys and pending <= pc):
            keys.append(key)
            last = pc
            continue
        if name in FROM_A or name.startswith(('NAMECALL', 'FASTCALL')):
            loaded.clear()
        loaded.pop(a, None)
        if name == 'LOADK' and pending <= pc:
            loaded[a] = d
        # shortcut: a chunk whose values come from loops or closures keeps its form.
        if touches(name, a, b, c, aux, table) is not False:
            break
        target = jump(name, pc, c, d)
        if target is not None:
            if target <= pc:
                break
            pending = max(pending, target)
    if not keys or size == 0 or 1 << (size - 1) != 1 << (len(keys) - 1).bit_length():
        return None
    inside = range(start + 1, last + 1)
    return None if any(target in inside and source not in inside for source, target in targets) else keys


def with_templates(chunk):
    """`chunk`, or a copy whose keyed constructors all start from a template."""
    from bytecode_roundtrip import OPCODES, OP_INDEX
    protos = []
    for proto in chunk.protos:
        rows, constants = None, None
        targets = None
        for at, row in enumerate(proto.insns):
            if OPCODES[row[1]] != 'NEWTABLE' or row[7] or not row[3]:
                continue
            if targets is None:
                targets = []
                for pc, op, _, _, c, d, e, _ in proto.insns:
                    name = OPCODES[op]
                    target = pc + 1 + e if name == 'JUMPX' else pc + 1 + d if name.startswith('FOR') else jump(name, pc, c, d)
                    if target is not None:
                        targets.append((pc, target))
            keys = template(chunk, proto, at, OPCODES, targets)
            if keys is None:
                continue
            if rows is None:
                rows, constants = {i: (r,) for i, r in enumerate(proto.insns)}, list(proto.constants)
            # The AUX word of NEWTABLE becomes an instruction of its own.
            rows[at] = ((row[0], OP_INDEX['DUPTABLE'], row[2], 0, 0, len(constants), 0, 0),
                        (row[0] + 1, OP_INDEX['NOP'], 0, 0, 0, 0, 0, 0))
            constants.append(('table', tuple(keys)))
        if rows is not None:
            proto = copy.copy(proto)
            proto.insns = [row for i in sorted(rows) for row in rows[i]]
            proto.constants = constants
        protos.append(proto)
    if all(a is b for a, b in zip(protos, chunk.protos)):
        return chunk
    chunk = copy.copy(chunk)
    chunk.protos = protos
    return chunk
