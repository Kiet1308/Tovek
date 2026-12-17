"""Paired Luau programs from the V3 design corpus.

The development set covers 48 hand-written helper shapes. The separately
frozen permutation set varies argument order, constants, and arity. Keep
the exact sources, line layouts and seed aligned with the checked-in lock.
Labels come from the compiler and are never passed to the decompiler.
"""

from dataclasses import dataclass
import random
import re


@dataclass(frozen=True)
class Case:
    group: str
    name: str
    family: str
    side: str
    opt: int
    debug: int
    source: str
    driver: str
    vectors: int
    helper: str
    caller: str
    order: tuple[int, ...] | None = None

    @property
    def expected(self) -> int:
        return int(self.side in ("written", "call") and self.opt == 2)

    @property
    def helper_id(self) -> int:
        # The nested function gets its own prototype before the helper.
        return int(self.name == "capture")


def development():
    # name, params, helper body, call-side arguments, direct rendering
    simple = [
        ("identity", "x", "x", "n", "n"),
        ("add", "x", "x + 9", "n", "n + 9"),
        ("signed", "x", "-x * 4 + 2", "n", "-n * 4 + 2"),
        ("polynomial", "x", "x*x + x*3 + 5", "n", "n*n + n*3 + 5"),
        ("several", "x, y", "x*7 + y/2", "n, m", "n*7 + m/2"),
        ("dot_self", "r", "r.value*r.value + r.scale", "obj", "obj.value*obj.value + obj.scale"),
        ("method", "r, x", "r:plus(x)", "obj, n", "obj:plus(n)"),
        ("table_read", "t, k", "t[k]", 'obj, "value"', 'obj["value"]'),
        ("and_or", "x, y", "x and y or 17", "flag, n", "flag and n or 17"),
        ("false_arm", "x, y", "if x then false else y", "flag, n", "if flag then false else n"),
        ("nil_arm", "x, y", "if x then nil else y", "flag, n", "if flag then nil else n"),
        ("relation", "x, y", "x <= y", "n, m", "n <= m"),
        ("negated", "x, y", "not (x < y)", "n, m", "not (n < m)"),
        ("builtin", "x", "math.abs(x)", "n", "math.abs(n)"),
        ("clamp", "x, y", "math.max(0, math.min(y, x))", "n, m", "math.max(0, math.min(m, n))"),
        ("concat", "s", 's .. "!"', "obj.name", 'obj.name .. "!"'),
        ("format", "x", '("n=%d"):format(x)', "n", '("n=%d"):format(n)'),
        ("constant_arg", "x, k", "x*k + 7", "n, 3", "n*3 + 7"),
        ("fold_all", "k", "k/60", "15", "15/60"),
        ("optional_flag", "x, b", "if b then x+3 else x-2", "n", "n-2"),
        ("nil_default", "x, d", "x or d", "flag, 37", "flag or 37"),
        ("call_arg", "x", "x * 2", "tap(n)", "tap(n) * 2"),
        ("call_arg_lhs", "x, y", "x - y", "tap(n), tap(m)", "tap(n) - tap(m)"),
        ("call_arg_order", "x, y", "y - x", "tap(n), tap(m)", "tap(m) - tap(n)"),
        ("unused_arg", "x, y", "x + 3", "n, tap(m)", "n+3"),
        ("call_kept", "x, y", "x + x + y", "tap(n), m", "tap(n) + tap(n) + m"),
        ("nested_callee", "cb, x", "cb(x + 2)", "tap, n", "tap(n + 2)"),
        ("nested_condition", "b, x", "b and x or 11", "flag, tap(n)", "flag and tap(n) or 11"),
        ("builtin_pack", "x", "math.modf(x/2)", "n", "math.modf(n/2)"),
    ]
    for name, params, expr, args, raw in simple:
        yield (name, params, "return " + expr, "local v = helper(" + args + ")\nreturn v", "local v = " + raw + "\nreturn v")
    yield ("let", "x", "local a = x*3\nreturn (a+5)*2+11", "local v=helper(n)\nreturn v", "local a=n*3\nlocal v=(a+5)*2+11\nreturn v")
    yield ("guard", "x, b", "if b then return x end\nreturn 13", "local v=helper(n,flag)\nreturn v", "if flag then return n end\nreturn 13")
    yield ("phi", "x, y", "local v=x\nif v < 0 then v=y end\nreturn v", "local r=helper(n,m)\nreturn r", "local r=n\nif r<0 then r=m end\nreturn r")
    yield ("two_values", "x, y", "return y, x", "local a,b=helper(n,m)\nreturn a,b", "local a,b=m,n\nreturn a,b")
    yield ("first_only", "x, y", "return y, x", "local a=helper(n,m)\nreturn a", "local a=m\nreturn a")
    yield ("nil_hole", "x", "return x,nil,3", "local a,b,c=helper(n)\nreturn a,b,c", "local a,b,c=n,nil,3\nreturn a,b,c")
    yield ("loop", "x, y", "local v=x\nfor i=1,y do v+=i end\nreturn v", "local a=helper(n,m)\nreturn a", "local a=n\nfor i=1,m do a+=i end\nreturn a")
    yield ("store", "t, x", "t.value=x", "helper(obj,n)\nreturn obj.value", "obj.value=n\nreturn obj.value")
    yield ("increment", "t, n", "t.value+=n", "helper(obj,n)\nreturn obj.value", "obj.value+=n\nreturn obj.value")
    yield ("guard_store", "t, b, x", "if b then t.value=x end", "helper(obj,flag,n)\nreturn obj.value", "if flag then obj.value=n end\nreturn obj.value")
    yield ("store_callback", "t, cb, x", "t.value=cb(x)\ncb(t.value+1)", "helper(obj,tap,n)\nreturn obj.value", "obj.value=tap(n)\ntap(obj.value+1)\nreturn obj.value")
    yield ("boolean_context", "x, y", "return x>=0 and x<y", "if helper(n,m) then return 13 end\nreturn -4", "if n>=0 and n<m then return 13 end\nreturn -4")
    yield ("tail_list", "x", "return x+1", "local t={7,helper(n)}\nreturn t[2],#t", "local t={7,n+1}\nreturn t[2],#t")
    yield ("nested_expr", "x", "return x*2+1", "return 3*(helper(n)-m)", "return 3*(n*2+1-m)")
    yield ("capture", "x", "local function g() return x end\nreturn g", "local g=helper(n)\nreturn g()", "local function g() return n end\nreturn g()")
    yield ("table", "x, y", "return {a=x,b=y}", "local t=helper(n,m)\nreturn t.a,t.b", "local t={a=n,b=m}\nreturn t.a,t.b")
    yield ("fixed_pack", "cb, x", "return (cb(x))", "return helper(pair,n)", "return (pair(n))")
    yield ("step_log", "cb, x", "cb(x)\ncb(x+1)\nreturn x", "local a=helper(tap,n)\nreturn a", "tap(n)\ntap(n+1)\nreturn n")
    yield ("compare_constant", "x, d", "if x<d then return d end\nreturn x", "local v=helper(n,0)\nreturn v", "if n<0 then return 0 end\nreturn n")


DRIVER = """
local function capture(...)
    local r = {tostring(select("#", ...))}
    for i = 1, select("#", ...) do
        local x = select(i, ...)
        r[#r+1] = typeof(x) .. "=" .. tostring(x)
    end
    return table.concat(r, "|")
end
local function pair(x) return x, nil, x+1 end
for _, n in ipairs({-5, 0, 7}) do
    for _, b in ipairs({false, true}) do
        local log = {}
        local function tap(x) log[#log+1]=tostring(x) return x end
        local obj={value=n+1, name="box", scale=3}
        function obj:plus(x) return self.value+x end
        local r = capture(f.run(n, 4, b, obj, tap, pair))
        print(r, obj.value, table.concat(log,","))
    end
end
"""


def layout(source: str, flat: bool) -> str:
    return " ".join(source.splitlines()) + "\n" if flat else source


def examples():
    for name, parameters, body, positive, manual in development():
        for opt, debug in [(2, 1), (2, 0), (2, 2), (1, 1)]:
            for form in ("multi", "flat"):
                for side, code in (("written", positive), ("manual", manual)):
                    source = "\n".join((
                        f"local function helper({parameters})", body, "end",
                        "local function run(n, m, flag, obj, tap, pair)", code,
                        "end", "return {run=run, helper=helper}", "",
                    ))
                    yield Case(f"O{opt}g{debug}-{form}-{side}", name, name, side, opt, debug,
                               layout(source, form == "flat"), DRIVER, 6, "helper", "run")


# family, argument count, result count, template, supports non-numeric inputs
FROZEN = (
    ("tuple3", 3, 3, "return {w}, {u}, {v}", True),
    ("tuple_nil", 2, 4, "return {v}, nil, {u}, {k}", True),
    ("tuple_repeat", 2, 3, "return {v}, {u}, {v}", True),
    ("guard_return", 2, 1, "if {v} then return {u} end\nreturn {k}", True),
    ("two_guards", 3, 1, "if {v} then return {u} end\nif {w} then return false end\nreturn {k}", True),
    ("branch_tuple", 3, 2, "if {w} then return {v}, {u} end\nreturn nil, {k}", True),
    ("sign", 2, 1, "return (-{u})*{k}+{v}", False),
    ("clamp_low", 2, 1, "if {u} < {v} then return {v} end\nreturn {u}", False),
    ("short_choice", 2, 1, "return {v} and {u} or {k}", True),
    ("double_use", 2, 1, "return {u}*{u}+{v}*{k}", False),
    ("bool_pair", 2, 2, "return not {v}, {u}", True),
    ("mix", 3, 1, "return ({v}*{k}-{u})+{w}", False),
)


def permutations():
    rng = random.Random(714309)
    for i, (family, arity, returns, body, boolean) in enumerate(FROZEN):
        for j in range(8):
            number = 100 + 8 * i + j
            helper, caller = f"compute{number}", f"apply{number}"
            args = [f"arg{number}{letter}" for letter in "ABCD"]
            order = rng.sample(range(4), 4)
            x, y, z = (args[p] for p in order[:3])
            u, v, w = (f"input{number}{letter}" for letter in "XYZ")
            constant = rng.randrange(2, 19)
            params = ", ".join([u, v, w][:arity])
            actual = ", ".join([x, y, z][:arity])
            outputs = ", ".join(f"result{index}" for index in range(returns))
            header = (f"local function {helper}({params})\n"
                      + body.format(u=u, v=v, w=w, k=constant)
                      + f"\nend\nlocal function {caller}({', '.join(args)})\n")
            end = "\nend\nreturn {" + f"{caller}={caller}, {helper}={helper}" + "}\n"
            sides = {
                "call": f"local {outputs} = {helper}({actual})\nreturn {outputs}",
                "manual": body.format(u=x, v=y, w=z, k=constant),
                "near": body.format(u=y, v=x, w=z, k=constant + 1),
            }
            vectors = ["1, 2, 3, 4", "7, -6, 3, 0", "0, 0, 0, 0", "5, 3, 11, 17", "-7, -5, -3, -9"]
            if boolean:
                vectors.extend(["nil, true, false, nil", "false, nil, 0, true", "true, false, nil, 'text'"])
            driver = "local function log(...) print(select('#', ...), ...) end\n"
            driver += "".join(f"log(f.{caller}({values}))\n" for values in vectors)
            for debug, form in [(1, "multi"), (2, "flat"), (0, "multi")]:
                for side, code in sides.items():
                    source = layout(header + code + end, form == "flat")
                    yield Case(f"g{debug}-{form}-{side}", str(number), family, side, 2, debug,
                               source, driver, len(vectors), helper, caller, tuple(order[:arity]))


def corpus():
    yield from examples()
    yield from permutations()


def manual_store(case):
    """A second hand-written shape with a dedicated result register.

    A syntactic write makes the local mutable to the compiler. Its dead
    branch emits no instructions at O2. The caller still has no helper call.
    """
    if case.side != "manual" or case.group not in {
        "g0-multi-manual", "O2g0-multi-manual", "O2g0-flat-manual", "O2g1-flat-manual",
    }:
        return None
    header, body = case.source.rsplit("local function " + case.caller, 1)

    def store(match):
        values = match[1].split(", ")
        names = ", ".join(f"slot{i}" for i in range(len(values)))
        return f"local {names} = {match[1]}; if false then {names} = nil end; return {names}"

    if case.family in {"tuple3", "guard_return", "two_guards", "clamp_low", "branch_tuple"}:
        body = re.sub(r"return (arg\d+[A-D](?:, arg\d+[A-D])*)", store, body)
    elif case.family in {"identity", "first_only"}:
        body = re.sub(r"local (\w+)\s*=\s*(n|m)\s+return \1\b",
                      r"local \1 = \2; if false then \1 = nil end; return \1", body)
    elif case.family == "guard":
        body = re.sub(r"return (n)\b", store, body)
    else:
        return None
    return header + "local function " + case.caller + body


def manual_expression(case):
    """Hand-written expressions with the same result register as an inline."""
    if case.group not in {"O2g0-multi-manual", "O2g0-flat-manual", "O2g1-flat-manual"}:
        return None
    head, body = case.source.rsplit("local function " + case.caller, 1)
    if case.family == "boolean_context":
        body = body.replace("if n>=0 and n<m then", "if (n>=0 and n<m) :: boolean then")
    elif case.family == "compare_constant":
        body = re.sub(r"if n<0 then return 0 end\s+return n",
                      "local v = if n<0 then 0 else n; return v", body)
    else:
        return None
    return head + "local function " + case.caller + body


def erased_actuals(case):
    """The second result contains the first argument. The caller drops it."""
    if case.family != "first_only" or case.side != "written" or case.opt != 2 or case.debug > 1:
        return
    for arg in ("m", "flag", "obj", "tap", "pair", "nil", "false", "true", "17", "0"):
        yield case.source.replace("helper(n,m)", f"helper({arg},m)")


def unused_positions(case):
    """With no parameter ranges, the effect can follow an unread formal."""
    if case.family != "unused_arg" or case.side != "written" or case.opt != 2 or case.debug > 1:
        return
    for ignored in ("nil", "false", "n"):
        yield case.source.replace("helper(n, tap(m))", f"helper(n, {ignored}, tap(m))")


def arity_rivals():
    """Different lexical callees can share a caller when an effect is unused."""
    start = ("local function short(x) return x+3 end "
             "local function long(x, ignored) return x+3 end "
             "local function run(x,y,tap) local result=")
    end = " return result end return {short=short,long=long,run=run}\n"
    for debug in range(3):
        for index, call in enumerate(("short(x,tap(y))", "long(x,tap(y))", "long(x,nil,tap(y))")):
            yield debug, index, start + call + end
