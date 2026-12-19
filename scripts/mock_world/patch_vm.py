#!/usr/bin/env python3
"""Copy the Luau VM files the mock world changes: python3 patch_vm.py LUAU_SOURCE_DIR OUTPUT_DIR

* ``lvmload``: reads bytecode whose opcodes are encoded, as Roblox writes it.
* ``lvmexecute``: a loop over a table visits its keys in one order, however the
  table was built; a mock compared with a string or a number gives an answer
  of its own, so that both ways of a dispatch run.
* ``ltable``, ``lfunc``, ``ludata``: number what they make, for that order.
* ``ldo``: tells when the stack ran out, at a depth that is the compiler's.

Each replacement must fit the pinned revision exactly, or the script stops.
"""
from pathlib import Path
import sys


def replaced(text, old, new, count=1):
    if text.count(old) != count:
        raise SystemExit(f"expected {count} of {old!r}, found {text.count(old)}: not the pinned Luau revision")
    return text.replace(old, new)


def after(text, case, marker, new):
    """Insert `new` after the first `marker` of an instruction's case."""
    at = text.index(marker, text.index(f"VM_CASE(LOP_{case})")) + len(marker)
    return text[:at] + new + text[at:]


def load(text):
    text = replaced(text, "static void resolveImportSafe(", "int mock_key = 1;\n\nstatic void resolveImportSafe(")
    read = "            p->code[j] = read<uint32_t>(data, size, offset);\n"
    return replaced(text, read, read + """        if (mock_key != 1)
            for (int j = 0; j < p->sizecode;)
            {
                p->code[j] = (p->code[j] & 0xffffff00) | uint8_t(p->code[j] * mock_key);
                j += Luau::getOpLength(LuauOpcode(LUAU_INSN_OP(p->code[j])));
            }
""")


def execute(text):
    native = "#define VM_HAS_NATIVE 1\n"
    text = replaced(text, native, native + "\nextern TValue mock_iter;\nint mock_eq(const TValue* a, const TValue* b);\n")
    text = replaced(text, "                        if (const TValue* fn = fasttm(L, mt, TM_ITER))\n",
                    """                        const TValue* fn = fasttm(L, mt, TM_ITER);
                        if (!fn && ttistable(ra) && !fasttm(L, mt, TM_CALL))
                            fn = &mock_iter;
                        if (fn)
""")
    answer = """                if (int me = mock_eq(ra, %s); me >= 0)
                {
                    pc += %s ? LUAU_INSN_D(insn) : 1;
                    VM_NEXT();
                }
"""
    for case, jumps in (("JUMPIFEQ", "me"), ("JUMPIFNOTEQ", "!me")):
        text = after(text, case, "VM_CASE_STKID rb = VM_REG(aux);\n", answer % ("rb", jumps))
    for case, kind in (("JUMPXEQKN", "number"), ("JUMPXEQKS", "string")):
        text = after(text, case, f"LUAU_ASSERT(ttis{kind}(kv));\n", answer % ("kv", "me != int(LUAU_INSN_AUX_NOT(aux))"))
    return text


def born(value, count):
    def patch(text):
        text = replaced(text, f"    return {value};\n", f"    mock_born({value});\n    return {value};\n", count)
        return text.replace("#include", "void mock_born(const void* object);\n#include", 1)
    return patch


def deep(text):
    for message in ("stack overflow", "C stack overflow"):
        text = replaced(text, f'        luaG_runerror(L, "{message}");\n', f'        mock_deep(), luaG_runerror(L, "{message}");\n')
    return text.replace("#include", "void mock_deep();\n#include", 1)


PATCHES = {"lvmload.cpp": load, "lvmexecute.cpp": execute, "ltable.cpp": born("t", 2), "lfunc.cpp": born("c", 2),
           "ludata.cpp": born("u", 1), "ldo.cpp": deep}


def main():
    source, output = Path(sys.argv[1]) / "VM" / "src", Path(sys.argv[2])
    output.mkdir(parents=True, exist_ok=True)
    for name, patch in PATCHES.items():
        (output / name).write_text(patch((source / name).read_text(encoding="utf-8")), encoding="utf-8")


if __name__ == "__main__":
    main()
