#!/usr/bin/env python3
"""Validate selected helper, guard and pack contracts across Luau compilers.

Only repository-owned fixtures and small deterministic drivers run in the
isolated benchmark VM. Compiler labels are used solely by this test.
"""
from __future__ import annotations

import argparse
import json
from pathlib import Path
import re
import subprocess
import tempfile

from inline_oracle import compile_labeled, digest
from bytecode_roundtrip import OPCODES, parse_chunk
from bytecode_dataflow import compare_dataflow

FIXTURES = Path(__file__).resolve().parents[1] / "luau-lifter/tests/fixtures"

DRIVERS = {
    "inlined_default_arguments": """
for _, at in { { 0.25, 1.5, -3 }, { 120, -0, 7.75 }, { -1e6, 33, 0.1 } } do
    log(f(at[1], at[2], at[3], 2))
    log(f(at[1], at[2], at[3]))
    log(f(at[1], at[2], at[3], -1.5))
end
log(pcall(f, 1, 2, 3, "x") == false, pcall(f, 1, {}, 3) == false)
""",
    "inlined_compared_constants": """
for _, case in { { 0, "open" }, { 1, "closed" }, { 2, "other" }, { 0, false } } do
    local coder, probs = { range = 4096, low = 7 }, { 12, 40, 33 }
    local part = setmetatable({ Position = 2, Moves = 0, Closed = 0 }, { __index = function(_, key) log("missing", key) end })
    log(f(coder, probs, part, case[1], case[2]))
    log(coder.range, coder.low, probs[1], probs[2], probs[3])
    log(part.Position, part.Moves, part.Closed, part.Mode)
end
log(pcall(f, {}, { 1, 2, 3 }, {}, 0, "open") == false)
""",
    "inlined_select_fallback": """
local function traced(tag, value)
    return setmetatable({}, {
        __index = function(_, key)
            log(tag, key)
            return value[key]
        end,
    })
end
for _, data in {
    { kind = "amount", value = -7, text = "99" },
    { kind = "amount", value = 0, text = "21" },
    { kind = "amount", value = false, text = "15" },
    { kind = "amount", text = "absent" },
    { kind = "ignored", value = 9 },
} do
    local value = traced("entry", data)
    log(f({
        traced("add", { mode = "add", payload = value }),
        traced("replace", { mode = "replace", payload = value }),
    }, false))
end
log(f({{ mode = "add" }, { mode = "replace", payload = false }}))
log(f({{ mode = "replace", payload = { kind = "amount", value = 9 } }, { mode = "clear" }}, 12))
local bad = pcall(f, {{ mode = "add", payload = { kind = "amount", value = {} } }})
log(bad)
for _, mode in {"replace", "written", "negative"} do
    local total, value = f({{ mode = mode, payload = { kind = "amount", text = "?" } }})
    log(total, value, 1 / value)
end
""",
    "returned_table_tree": """
local function inspect(value)
    for k, v in value do
        log(k, v)
    end
end
log(f.first.label, f.first.ready, f.first.invoked, f.last.invoked)
inspect(f.first)
inspect(f.large)
f.large.k3 = nil
f.large.extra = "new"
f.large.k3 = 103
inspect(f.large)
inspect(f.last)
""",
    "captured_relations": """
for _, bound in {3, 4, 5, 0/0} do
    local check = f.compare(bound)
    local object = setmetatable({}, { __len = function() return 4 end })
    log(check(object))
    local test = f.test(bound)
    log(test({get = function() return object end}))
    log(test(nil))
end
local check, set = f.changing(3)
local hits = 0
local item = setmetatable({}, {
    __unm = function()
        hits += 1
        set(5)
        return 4
    end,
})
log(check(item), hits)
set(3)
log(check(-4), hits)
set(4)
log(check(-4), hits)
log(check(0/0), hits)
""",
    "zero_hash_methods": """
local record = f(7)
for key in record do log(key, typeof(record[key])) end
log(record:get(), record:show(), record:run())
""",
    "import_argument_order": """
local function exercise(lookup)
    local env = {}
    local function before(v) return v .. "-before", 1 end
    local function after(v) return v .. "-after", 2 end
    env.require = before
    env.math = { abs = before }
    env.game = {
        GetService = function(self, key)
            env.require = after
            env.math.abs = after
            return { Contents = { Helper = key } }
        end,
    }
    setfenv(lookup, env)
    log(lookup())
    log(lookup())
end
exercise(f.fetch)
exercise(f.magnitude)
""",
    "constructor_positions": """
local function step(index)
    log("step", index)
    return index, nil, index * 10
end
local record = f.build(step)
log(record.title, record.jobs[1], record.jobs[2], record.jobs[3], record.jobs[4], record.jobs[5])
log(f.send(function(a, b)
    return a.online, a.retries, b.online, b.retries, a == b
end))
f.options(function(record)
    for key, value in record do log(key, value) end
end)
local function pick(value, index)
    log("pick", value, index)
    return nil, "extra"
end
for _, wrap in {true, false} do
    local id, items = f.choose(pick, false, 2, wrap)
    log(id, typeof(items), if wrap then items[1] else items)
    local other, fallback = f.choose(nil, "abc", 3, wrap)
    log(other, typeof(fallback), if wrap then fallback[1] else fallback)
end
""",
    "boolean_choice": """
local calls = 0
local function inspect(a, b)
    calls += 1
    log("inspect", calls, typeof(a), typeof(b))
    return calls % 2 == 0, "unused"
end
local mt = { __eq = function(a, b)
    log("eq", calls, a.key, b.key)
    return a.key == b.key
end }
local a, b = setmetatable({key = 1}, mt), setmetatable({key = 1}, mt)
log(f(nil, nil, inspect))
log(f(false, nil, inspect))
log(f(0/0, 0/0, inspect))
log(f(0/0, 42, inspect))
log(f(a, 1, inspect))
log(f(a, b, inspect))
log(f(a, b, inspect))
log(f(a, a, inspect))
b.key = 2
log(f(a, b, inspect))
log(f(inspect, log, inspect))
log(f(inspect, inspect, inspect))
log(calls)
""",
    "inlined_capture_before_return": """
log(f(true, 10))
log(f(false, 10))
log(f(true, -3))
log(f(false, -4))
""",
    "inlined_returned_closure": """
local item = {count = 1}
local original = f.reader(item)
local a, r1, r2 = f.both(item, false)
local b, r3, r4 = f.both(item, false)
log(a == b, a == original, r1, r2 == item, r3, r4 == item)
item.count = 5
local x, y = a()
log(x, y.count, original().count)
log(f.run(item) == item, f.manual(item) == item)
log(f.run(nil))
local c, m, n = f.both(nil, 7)
log(m, n, c())
local one, two = f.counter(1), f.counter(1)
log(one(), two(), one(), one == two)
""",
    "inlined_scalar_slices": """
for _, n in {-3, -0.0, 0, 1, 9, 0/0} do
    log(f.nested(n, 3))
    log(f.branch(n, 2))
    log(f.list(n))
    log(f.duplicated(n))
    log(f.manual(n, -4))
    log(f.different(n, 10))
end
local seen = 0
local mt = {
    __mul = function(_, b) seen += 1 log("mul", seen, b) return seen end,
    __add = function(_, b) seen += 1 log("add", seen, b) return nil end,
}
local x = setmetatable({}, mt)
log(f.nested(x, 7))
log(f.list(x))
log(f.duplicated(x))
local a, b = f.fields(x, x)
log(a == b, a == x)
log(f.fields(nil, false))
log(f.fields(false, nil))
local left, right = f.pack(1, 2), f.pack(1, 2)
left.one = 5
log(left ~= right, right.one, left.one, left.two)
""",
    "inlined_store_readback": """
local function proxy(failure)
    local current = 10
    return setmetatable({}, {
        __newindex = function(_, key, next)
            log("write", key, next)
            if failure == "write" then error("write", 0) end
            current = (next or 0) * 3
        end,
        __index = function(_, key)
            log("read", key, current)
            if failure == "read" then error("read", 0) end
            current += 1
            return current
        end
    })
end
for _, kind in {"none", "read", "write", "tap"} do
    local function tap(n)
        log("tap", n)
        if kind == "tap" then error("callback", 0) end
        return n + 1, "unused"
    end
    for _, proc in {f.set, f.increment, f.manual, f.different} do
        log(pcall(proc, proxy(kind), 4))
    end
    for _, flag in {true, false} do
        log(pcall(f.guarded, proxy(kind), flag, 6))
        log(pcall(f.bypass, proxy(kind), flag, 8))
    end
    log(pcall(f.publish, proxy(kind), tap, 5))
    log(pcall(f.dynamic, proxy(kind), "key", 1))
end
log(f.set({}, nil))
log(f.dynamic({}, 8, false))
""",
    "inlined_dispatch": """
for _, n in {-7, -0.0, 0.25, 15} do
    log(f.absolute(n))
    log(f.manual(n))
    log(f.split(n))
    log(f.integral(n))
    log(f.clamped(n, 2))
    log(f.clamped(2, n))
end
local count = 0
local obj = setmetatable({}, {__index = function(_, key)
    count += 1
    log("index", key, count)
    if key == "error" then error("lookup failed", 0) end
    if key == "name" then return "node" end
    return count + 1
end})
local function read(value) log("call", value == obj, count) return count + 8, -3 end
log(f.label(obj))
for _, fn in {f.both, f.opposite} do
    log(fn(obj, "field", read))
    log(pcall(fn, obj, "error", read))
    log(pcall(fn, obj, "field", function() log("failed") error("call failed", 0) end))
end
log(count)
""",
    "inlined_callback_bodies": """
local function many(n) log("many", n) return n, nil, false, n + 3 end
local function empty(n) log("empty", n) end
local function failing(n) log("fail", n) error("observed", 0) end
for _, fn in {f.first, f.fixed, f.manual, f.open, f.steps, f.otherOrder} do
    log(fn(many, 5))
    log(fn(empty, 3))
    log(pcall(fn, failing, 7))
end
local function read(n) log("read", n) return n + 1, 12 end
local function write(n) log("write", n) return n * 4, nil end
log(f.feed(read, write, 10))
log(pcall(f.feed, failing, write, 11))
log(pcall(f.feed, read, failing, 12))
for _, x in {false, true, 0, "s"} do log(f.defaulted(x), f.gated(x)) end
log(f.defaulted(nil), f.gated(nil))
log(f.width("hello"))
log(f.width(setmetatable({}, {__len=function() log("len") return 42 end})))
log(pcall(f.width, setmetatable({}, {__len=function() error("length", 0) end})))
""",
    "inlined_intermediate": """
for _, name in {"display", "raw", "separate"} do
    for fail = 0, 2 do
        local count = 0
        local item = setmetatable({}, {__index = function(_, key)
            count += 1
            log("read", name, count, key)
            if fail == 1 then error("index failed", 0) end
            return setmetatable({}, {__concat = function(_, suffix)
                log("append", suffix)
                if fail == 2 then error("concat failed", 0) end
                return "name" .. suffix
            end})
        end})
        log(pcall(f[name], item))
        log("reads", count)
    end
end
for _, name in {"compute", "explicit", "direct"} do
    local item = setmetatable({}, {__mul = function(_, times)
        log("mul", name, times)
        return setmetatable({}, {__add = function(_, extra)
            log("add", extra)
            return 7
        end})
    end})
    log(name, f[name](4, item))
    log(name, f[name](9, 6))
end
""",
    "inlined_result_transport": """
for _, name in {"sum", "standalone"} do
    for _, limit in {-3, 0, 1, 3.5, 8} do
        log(name, limit, f[name](limit, 33))
    end
    local n = setmetatable({}, {__add = function(_, i) log("index", i) return i * 10 end})
    log(name, f[name](4, n))
end
for _, name in {"choose", "manual"} do
    for _, x in {-2, 0, 5} do
        log(name, x, f[name](x, nil), f[name](x, false), f[name](x, 0))
    end
end
for _, name in {"track", "separate", "reverse"} do
    for _, fail in {0, 1, 2} do
        local count = 0
        local function sink(value)
            count += 1
            log(name, count, value)
            if count == fail then error("stopped", 0) end
            return value, nil
        end
        log(pcall(f[name], 4, sink))
    end
end
""",
    "inlined_argument_schedule": """
for _, name in {"backwards", "reused", "guarded", "separate", "forwards", "shared",
                "duplicated", "conditional", "prior", "ambiguous"} do
    for _, fail in {0, 1, 2} do
        local count = 0
        local function tap(value)
            count += 1
            log(name, count, value)
            if fail == count then error("callback failed", 0) end
            return 10 * count + value, false, "discarded"
        end
        log(pcall(f[name], tap, 3, 5))
        log("calls", count)
    end
end
for _, flag in {false, true} do
    local function check(value) log("read", value) return false, 99 end
    log("condition", flag, f.guarded(check, 1, flag), f.conditional(check, 1, flag))
end
""",
    "inlined_unread_actual": """
for _, name in {"trailing", "leading", "separate", "assigned", "excess", "manual"} do
    for mode = 1, 4 do
        local count = 0
        local function tap(value)
            count += 1
            log(name, "tap", count, value)
            if mode == 1 then return end
            if mode == 2 then return false, nil, 5 end
            if mode == 3 then error("failed", 0) end
            return value
        end
        log(pcall(f[name], tap, 15, 3))
        log("completed", count)
    end
end
""",
    "inlined_eager_arguments": """
for _, name in {"run", "manual", "opposite", "twice", "skipped", "separate", "chained"} do
    for _, fail in {0, 1, 2} do
        local count = 0
        local function tap(input, other)
            count += 1
            log(name, count, input, other)
            if count == fail then error("tap failed", 0) end
            return input * 10 + count, nil, "ignored"
        end
        log(pcall(f[name], tap, 3, 9))
        log("total", count)
    end
end
-- A fixed first result can be false or missing entirely. skipTail must
-- still evaluate the call, and its own arity is independent of tap's.
log(f.skipped(function(a) log("empty", a) end, 2, 9))
log(f.skipped(function(a) log("false", a) return false, nil, 3 end, 2, 9))
""",
    "conditional_values": """
local function yes() log("yes") return false, "second", nil end
local function no() log("no") return nil, false, 13 end
local function empty() log("none") end
local function fail() log("fail") error("chosen failure", 0) end
local function prior() log("prior") return 18, 19 end
local function consume(...) log("consume", ...) return ... end
for _, flag in {true, false} do
    local function test() log("test", flag) return flag, not flag end
    local function opposite() log("second", not flag) return not flag end
    for _, call in {f.pick, f.held} do
        log(call(test, yes, no))
        log(call(test, empty, empty))
        log(pcall(call, test, fail, no))
        log(pcall(call, test, yes, fail))
    end
    log(f.vararg(flag, no, nil, false, 10))
    log(f.vararg(flag, yes))
    log(f.nested(test, prior, yes, no, consume))
    log(f.shared(test, opposite, yes, fail, no))
    log(f.shared(test, test, fail, empty, yes))
end
local value = setmetatable({}, {__len = function() log("length") return 12 end})
log(f.size(value, nil))
log(f.size(value, 4))
log(f.size("test", 0))
log(pcall(f.size, setmetatable({}, {__len = function() error("length failed", 0) end}), 2))
""",
    "inlined_reductions": """
local mt = {}
local function make(value)
    return setmetatable({value = value}, mt)
end
mt.__add = function(a, b)
    if type(a) == "number" then
        log("right", a, b.value)
        return make(a + b.value)
    end
    log("left", a.value, b)
    return make(a.value + b)
end
for _, fn in {f.run, f.reversed, f.different, f.keep} do
    log(fn(17, 2, 3, 1))
    log(fn(-4, 11, 2, 3))
    log(fn(0, -5, 4, -2))
end
for _, fn in {f.run, f.reversed, f.keep} do
    local value = make(2)
    local result = fn(value, 0, 1, 1)
    log(result == value)
    log(fn(value, 5, 1, 2).value, value.value)
end
""",
    "inlined_ordered_reads": """
for _, read in {f.sample, f.lookup, f.manual, f.other, f.single} do
    local count = 0
    local obj = setmetatable({}, {__index = function(_, key)
        count += 1
        log(count, #key, string.byte(key, 1, #key))
        return count + 2, "discarded"
    end})
    log(read(obj))
    log(count)
    local fail = setmetatable({}, {__index = function() error("lookup failed", 0) end})
    log(pcall(read, fail))
end
local x = setmetatable({}, {__concat = function(_, suffix)
    log("concat", suffix)
    return suffix, 12
end})
log(f.message(x, "done"))
log(f.message("ok", "!"))
""",
    "checked_order": """
local function meta(key)
    return setmetatable({}, {__index = function(_, member) log(if type(key) == "table" then key.id else key, member) return key end})
end
local function yes() log("yes") return true, 42 end
local function no() log("no") return false, 0 end
local function read(key) log(key) return key, 0 end
log(f.greater(read), f.less(read))
log(pcall(f.greater, function(k) log(k) if k == "right" then error("right failed", 0) end return 1 end))
log(pcall(f.greater, function(k) log(k) error("left failed", 0) end))
log(f.atLeast(meta(4), meta(2), yes, no))
log(f.atLeast(meta(0/0), meta(2), yes, no))
log(f.negative(meta(0/0), meta(2)))
local mt = {
    __le = function(a,b) log("le", a.id, b.id) return a.id <= b.id end,
    __lt = function(a,b) log("lt", a.id, b.id) return a.id < b.id end
}
local a,b = setmetatable({id=2}, mt), setmetatable({id=5}, mt)
log(f.atLeast(meta(a), meta(b), yes, no))
log(f.greater(function(k) log(k) return if k == "left" then a else b end))
local values = {1, nil, 3, n=2}
local saved, now = f.packed(values, values.n), f.current(values)
values[1], values.n = false, 3
log(saved())
log(now())
""",
    "guarded_fields": """
local proxy = setmetatable({}, {__index = function(_, key) log("read", key) return 24 end})
local a = f.new(7, 2, false)
local b = f.new(proxy, nil, nil)
for _, item in {a, b} do
    log(item.Current == item.Target, item.Direction, item.Rate, item.Limit)
    log(getmetatable(item) == f.meta)
end
log(f.changed(1,2,3,nil).Limit, f.changed(1,2,3,true).Limit)
log(pcall(f.new, setmetatable({}, {__index = function() error("invalid", 0) end})))
""",
    "store_hash": """
for _, make in {f.make, f.dotted} do
    for _, keys in {{a="one", b="two"}, {a="default", b="one"}, {a=1,b="x"}} do
        local t=make(keys)
        log(t.default, t[keys.a], t[keys.b])
    end
    log(pcall(make, {}))
end
""",
    "checked_exits": """
f.numeric(1, 7, log, function(i) log("stop?",i) return i == 6 end)
f.numeric(2, 1, log, function() error("unreachable") end)
f.generic({false, true, "end", "unreachable"}, log)
f.nested({{1,2,3}, {}, {2,4}, {5}}, function(v) log(v) return v == 2 end)
f.skip({0, 4, 0, -1, 6}, log)
f.skip({0, 4, 0, 1, 6}, log)
local n=0
f.conditional(function() n+=1 log("test",n) return n < 10 end,
    function() log("break?",n) return n >= 5 end,
    function() log("defer?",n) return n % 2 == 0 end,
    function() log("work",n) end)
""",
    "checked_while": """
local leaf = {key="leaf"}
local branch = {child=leaf}
local root = setmetatable({}, {__index = function(_, k) log(k) return branch end})
log(f.move(root).key, f.move(leaf).key)
log(f.seek(nil, "answer"))
log(f.seek({next={next={answer=false}}}, "answer"))
log(f.seek({next={answer="yes"}}, "answer"))
local function step(n) log("step", n) return n*3, 42 end
log(f.accumulate(0, step))
log(f.accumulate(5, step))
log(f.accumulate(0/0, step))
local count = 0
local function ready() log("test", count) return count < 3, 55 end
f.each(ready, function() count+=1 log("action", count) end)
log(count)
""",
    "checked_reductions": """
local function odd(key, value) log(key, value) return value % 2 == 1 end
local function choose(i) log(i) return i > 0 end
log(f.count({}, odd))
log(f.count({1, 2, 9, 0, 11}, odd))
log(f.range(-4, 6, 2, choose))
log(f.range(7, -5, -3, choose))
log(f.range(1, -5, 2, choose))
log(f.bounds({}))
log(f.bounds({9, 2, 8, 0, 15, -5}))
log(f.bounds({0, 0/0, 1}))
log(f.previous({false, "x", false, true, 0, false, "y"}, log))
log(pcall(f.range, 0, 4, 1, function(i) if i == 2 then error("stop", 0) end return true end))
""",
    "import_constructor": """
local function read(key) log(key) return key, "discarded" end
local a, mt = f(read)
local b, other = f(read)
log(a.name, a.ticks, a == b, mt == other)
log(table.isfrozen(mt), table.isfrozen(a), mt.__index.kind, mt.__index.ticks)
log(pcall(f, function(key) if key == "second" then error("stop", 0) end return nil end))
""",
    "checked_iteration": """
f.visit({13, 25, 81}, log)
f.visit({}, log)
local function triple()
    log("iterator")
    return function(state, index)
        log("advance", state, index)
        if index == nil then return 4, false, "extra" end
        if index < 5 then return index+1, nil, 91 end
        return nil
    end, "state", 3
end
f.custom(triple, log)
f.explicit(triple, log)
local function run(a,b,c)
    local params = {a,b,c}
    f.range(function(i) log("bound", i) return params[i], 99 end, log)
end
run(2,8,3)
run(5,-1,-2)
run(3,1,1)
f.grid(2,3,log)
log(f.sum({}))
log(f.sum({2,3,4}))
""",
    "checked_tables": """
local function read(key)
    log("read", key)
    return key, nil, key .. "-extra"
end
local record, result, rest = f.pack(read, false, nil, 7)
log(record.first, record.last, record.count, record.none)
log(result[1] == record, result[2], result[3], result[4], result[5], result[6], result[7])
log(rest[1], rest[2], rest[3], rest[4], rest[5])
local state = f.mutate(function(t)
    log(t.value, t.count, t.next)
    return 12
end)
log(state.value, state.next == state)
local t = f.keyed(read)
for key, value in pairs(t) do log(key, value) end
""",
    "checked_captures": """
local saved = {}
local remembered = f.remember(saved)
log(remembered(10) == saved)
local read, add, make = f.counter(12)
local nested = make()
log(read(), nested())
log(add(19), read(), nested())
log(add(-5), read(), nested())
local a, b, initial = f.independent(7)
log(a(1), b(-2), a(5), b(6), initial, a == b)
local x, y = f.independent(100)
log(x(1), y(1), a(0), b(0), x == a, y == b)
""",
    "checked_branches": """
f.report(nil, true, log)
f.report(11, false, log)
f.report(11, true, log)
f.report(false, true, log)
local function left() log("left") return nil, "discard" end
local function right() log("right") return false, 45 end
log(f.chosen(true, left, right))
log(f.chosen(false, left, right))
log(f.default(false, 15, left))
log(f.default(true, 15, right))
log(f.same(nil, false, right))
log(f.same(nil, nil, right))
log(f.same(3, 3, left))
local function observe(a, b)
    log(f.order(a, b))
    log(f.compare(a, b))
end
observe(1, 2)
observe(1, 1)
observe(2, 1)
observe(0 / 0, 2)
local mt = {
    __lt = function(a,b) log("lt", a.tag, b.tag) return false end,
    __le = function(a,b) log("le", a.tag, b.tag) return true end,
    __eq = function(a,b) log("eq", a.tag, b.tag) return false end,
}
observe(setmetatable({tag="a"}, mt), setmetatable({tag="b"}, mt))
""",
    "shape_and_select": """
local service = {allows = function(self, target)
    log("allowed", target)
    return target == 19, "unused"
end}
local obj = {}
log(f.apply(obj, service, false))
log(f.apply(obj, service, 17))
log(f.apply(obj, service, 19))
log(f.frozen.__index.kind, f.frozen.__index.cycle)
log(table.concat(f.keys, ","))
""",
    "guarded_capture": """
local owner = { locks = {a=17, b=20} }
function owner:build(key)
    log("build", key)
    if key == "b" then self.locks[key] = 0 end
    return key
end
function owner:use(item) log("use", item) end
local prepare, schedule = f(owner, "locks")
log(schedule("a", 19)())
log(schedule("a", 17)())
log(schedule("b", 20)())
log(prepare("b", 20))
""",
    "guarded_short_circuit": """
local provider = { fetch = function(self, id) log("fetch", id) return id, "extra" end }
local lookup, handler = f(provider, false)
handler({Primary=17})(log)
handler({Secondary=13})(log)
handler({})(log)
handler(false)(log)
local _, useDefault = f(provider, 57)
useDefault({Primary=11})(log)
local t = setmetatable({}, { __index = function(self, key)
    log("read", key)
    if key == "Secondary" then return 23 end
    return false
end })
handler(t)(log)
log(lookup(t))
""",
    "inlined_recursive_capture": """
local function transform(x) log("map", x) return {x, x+2} end
local first = f.pipeline({1,2,3}, transform)
log(table.concat(first, ","))
log(table.concat(f.pipeline({8}, transform), ","))
log(table.concat(f.collect({{5,{6}},7}, 2), ","))
""",
    "guarded_results": """
local g = f(function(a,b) return a,b,nil,91 end)
log(g(false))
log(g(true, 12, nil))
log(g(true, nil, 15))
log(g(false))
""",
    "inlined_pairs": """
log(f.bundle(11, 12, 13, 14))
log(f.bundle(nil, true, false, nil))
log(f.handwritten(nil, true, false, nil))
""",
    "inlined_tuple": """
log(f.read(1, 2, 3, 4))
log(f.read(false, 17, nil, true))
log(f.written(1, 2, 3, 4))
""",
    "inlined_single_line": """
log(f.choose(true, nil))
log(f.choose(false, 12))
log(f.manual(true, nil))
log(f.manual(false, 12))
""",
    "inlined_record_overrides": """
local old = {key = 7}
local key = {compareTo = function(_, other) log("compare", other); return other - 8 end}
for _, name in {"attach", "direct"} do
    local a = f[name](key, false, old)
    local b = f[name](key, nil, nil)
    log(name, a.key == key, a.value, a.weight, a.enabled, a.parent == old, rawget(b, "value"))
    log(a.origin.x, a.origin.y, a.origin == b.origin)
    a.origin.x = 11
    log(b.origin.x)
    for field in a do log("field", field) end
end
local same = {key = 8}
log("early", f.attach(key, "same", same) == same)
local observed
local function callback(node)
    log("before", node.enabled, node.weight, node.parent, node.origin.x, node.origin.y)
    observed = node
    return 42, 64
end
local out = f.computed(key, "payload", callback)
log("after", out == observed, out.weight)
""",
    "inlined_dynamic_record": """
local items = {}
f.append(items, 4, false)
f.append(items, 2, nil)
log(items[4].x, items[4].y, items[2].x, items[2].y, items[4] == items[2])
for _, name in {"project", "manual"} do
    f[name](items, 8)
    log(name, items[1].x, 1 / items[1].y)
end
for _, name in {"pair", "alternate"} do
    local a = setmetatable({}, {__mul = function(_, n) log("multiply", n) return 13 end})
    local b = setmetatable({}, {__add = function(_, n) log("add", n) return 9 end})
    f[name](items, a, b)
    for key, value in items[1] do log(name, key, value) end
end
f.holes(items, nil)
log(items[1].x, items[1].z)
""",
    "inlined_record": """
local a,b,c = f.points()
log(a.x, a.y, b.x, b.y, c.x, c.y, a == b, b == c)
b.x = 22
log(c.x, b.x)
""",
    "inlined_results": """
local seen = 0
local function tap(x)
    seen += 1
    return x, 100, nil
end
local object = {send = function(self, x) return x, nil, 11 end}
log(f.onlyFirst(object, 13))
log(f.onlyFirst(object, nil))
log(f.observe(false, tap, 20))
log(f.observe(true, tap, nil))
log(f.observe(true, tap, 14))
log(seen, f.lower(13))
""",
}
# Minimum labeled calls in the pinned O2 profile, including the negative
# controls in the same file. No more calls can be claimed than observed.
EXPECTED = {"inlined_ordered_reads": 3, "inlined_reductions": 1, "inlined_eager_arguments": 3,
            "inlined_unread_actual": 5,
            "inlined_argument_schedule": 3,
            "inlined_result_transport": 3,
            "inlined_intermediate": 2,
            "inlined_dynamic_record": 4,
            "inlined_default_arguments": 4,
            "inlined_compared_constants": 8,
            "inlined_select_fallback": 2,
            "inlined_record_overrides": 3,
            "inlined_capture_before_return": 1,
            "inlined_callback_bodies": 7, "inlined_dispatch": 5, "inlined_store_readback": 7,
            "inlined_scalar_slices": 5, "inlined_returned_closure": 2,
            "guarded_capture": 1, "guarded_short_circuit": 1, "inlined_recursive_capture": 2,
            "inlined_pairs": 2, "inlined_tuple": 1, "inlined_record": 2,
            "inlined_results": 3, "inlined_single_line": 1}


def run(cmd):
    return subprocess.run(cmd, capture_output=True, check=True, timeout=25).stdout


def allocations(data):
    return [(f.id, b, aux) for f in parse_chunk(data, 1).protos
            for _, op, _, b, _, _, _, aux in f.insns if OPCODES[op] == "NEWTABLE"]


def check_capture_link(helper, caller, item):
    """Reconstruct the recorded substitution directly from both CAPTURE lists."""
    args = item["arguments"]
    if not args or len(args) != helper.num_params or len(args) > 16:
        raise ValueError("invalid factory parameter count")
    limit = len(args) + 1
    if len(helper.insns) != limit + 1 or len(caller.insns) <= limit + 1:
        raise ValueError("missing result handoff")
    slots = []
    for body in (helper, caller):
        pc, code, destination, _, _, child, *_ = body.insns[0]
        if (pc or OPCODES[code] != "NEWCLOSURE" or not 0 <= child < len(body.children)
                or body.children[child] != item["child_prototype"]):
            raise ValueError("wrong factory child")
        captured = []
        for _, code, mode, register, *_ in body.insns[1:limit]:
            if OPCODES[code] != "CAPTURE" or mode or register >= body.num_params:
                raise ValueError("factory must copy parameters by value")
            captured.append(register)
        slots.append(captured)
        at, code, a, b, *_ = body.insns[limit]
        if body is helper:
            if OPCODES[code] != "RETURN" or a != destination or b != 2:
                raise ValueError("factory does not return exactly its closure")
        elif (OPCODES[code] != "MOVE" or b != destination
              or item["embedded_pcs"] != [0, at + 1] or item["results"] != "scalar"):
            raise ValueError("incorrect embedded closure boundary")
    if sorted(slots[0]) != list(range(len(args))):
        raise ValueError("missing or repeated capture slot")
    for formal, actual in zip(*slots, strict=True):
        if args[formal] != {"kind": "parameter", "slot": actual}:
            raise ValueError("wrong argument for captured parameter")


def check_decisions(data, engine):
    """Check diagnostic coordinates against the original compiler bytes."""
    protos = parse_chunk(data, 1).protos
    if engine["omitted_helper_decisions"] or len(engine["closed_helpers"]) > 1024:
        raise ValueError("incomplete helper audit for small fixture")
    for row in engine["closed_helpers"]:
        source = protos[row["caller"]]
        operations = {pc: OPCODES[op] for pc, op, *_ in source.insns}
        matches = row.get("matches", [])
        if [item["prototype"] for item in matches] != row["committed"]:
            raise ValueError("missing or misordered helper detail")
        for item in matches:
            child = protos[item["prototype"]]
            if item["prototype"] not in row["candidates"] or len(item["arguments"]) > child.num_params:
                raise ValueError("substitution outside candidate set or parameter count")
            next_effect = 0
            for arg in item["arguments"]:
                if arg["kind"] == "eager":
                    if arg["ordinal"] != next_effect:
                        raise ValueError("missing, repeated or reordered eager operand")
                    next_effect += 1
                elif arg["kind"] == "parameter":
                    if not 0 <= arg["slot"] < source.num_params:
                        raise ValueError("argument refers to a nonparameter")
                elif arg["kind"] != "literal":
                    raise ValueError("unsupported helper input")
            if "retained_read_pc" in item:
                if item["results"] != "discard" or operations.get(item["retained_read_pc"]) not in {
                    "GETTABLE", "GETTABLEKS", "GETTABLEN"
                }:
                    raise ValueError("retained read is not a table read outside a void helper")
            if item["evidence"] == "closure_capture":
                check_capture_link(child, source, item)
            if item["evidence"] == "embedded_interval":
                start, end = item["embedded_pcs"]
                if start not in operations or end not in operations or start >= end or item["results"] != "scalar":
                    raise ValueError("bad embedded instruction interval")
                slots = {reg for _, a, b, reg in source.debug_locals if (a, b) == (start, end)}
                if any(arg.get("slot") not in slots for arg in item["arguments"]):
                    raise ValueError("no matching private alias for the interval")
                if "child_prototype" in item:
                    nested = item["child_prototype"]
                    if nested not in child.children or nested not in source.children:
                        raise ValueError("closure sites refer to different child prototypes")


ALL_PROFILES = {"import_argument_order", "zero_hash_methods", "captured_relations"}


def profiles(name):
    if name in {"inlined_argument_schedule", "inlined_result_transport", "inlined_intermediate"}:
        for opt in range(3):
            yield opt, 0, "adaptive"
        return
    if name == "inlined_returned_closure":
        yield 2, 0, "adaptive"
        yield 2, 1, "adaptive"
    if name in ALL_PROFILES:
        # The stripped version can use the direct engine even when a
        # named input goes through the general CFG path.
        for opt in range(3):
            for debug in range(3):
                for engine in ("adaptive", "general"):
                    yield opt, debug, engine
        return
    debug = 2 if name in {"inlined_single_line", "inlined_ordered_reads", "inlined_reductions",
                          "inlined_eager_arguments", "inlined_callback_bodies", "inlined_dispatch",
                          "inlined_store_readback", "inlined_scalar_slices",
                          "inlined_returned_closure"} else 1
    for opt in range(3):
        yield opt, debug, "adaptive"


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    for flag in ("compiler", "labeled", "vm", "lifter", "report"):
        parser.add_argument("--" + flag, type=Path, required=True)
    args = parser.parse_args()
    rows = []
    with tempfile.TemporaryDirectory() as temp:
        work = Path(temp)
        for name, driver in DRIVERS.items():
            path = FIXTURES / (name + ".luau")
            harness = work / "driver.luau"
            harness.write_text("local function log(...) print(select('#', ...), ...) end\n" + driver,
                               encoding="utf-8")
            driver_bc = work / "driver.luaubc"
            driver_bc.write_bytes(run([args.compiler, "--binary", "--fflags=false", "-O1", "-g1", harness]))
            for opt, debug, engine in profiles(name):
                raw, events = compile_labeled(args.compiler, args.labeled, path, opt, debug)
                pinned = name not in ALL_PROFILES or debug == 1
                if name == "inlined_returned_closure":
                    pinned = debug == 2
                if opt == 2 and pinned and path.with_suffix(".luaubc").read_bytes() != raw:
                    raise ValueError(f"{name}: committed bytecode differs")
                original = work / (name + ".luaubc")
                original.write_bytes(raw)
                expected = run([args.vm, original, driver_bc])
                if not expected:
                    raise ValueError(f"{name}: driver has no observations")
                stats = work / "stats.json"
                cli = [args.lifter, original, "--strict-no-synthetic-control"]
                if engine == "general":
                    cli.extend(["--engine", "general"])
                if name == "inlined_recursive_capture":
                    cli.append("--assume-standard-libraries")
                source = run(cli)
                observed = run([*cli, "--stats-json", stats])
                if observed != source:
                    raise ValueError(f"{name}: source changed under observation")
                if name == "boolean_choice" and not all(token in source for token in
                        (b"local isTable =", b"local isFunction =", b"return if ", b"elseif ", b"else false")):
                    raise ValueError(f"{name} O{opt}: lost the type flags or the Boolean return chain")
                report = json.loads(stats.read_bytes())["scripts"]
                if len(report) != 1:
                    raise ValueError(f"{name}: incomplete statistics")
                check_decisions(raw, report[0]["engine"])
                if name == "inlined_compared_constants" and opt == 2:
                    wanted = (b", 1, 0)", b", 2, 1)", b" + 1, 1)", b', "open", ', b', "closed", ', b", mode, 3)")
                    missing = [tail for tail in wanted if tail not in source]
                    # The written copy of `encode` keeps its own shift.
                    if missing or source.count(b".range, 3)") != 2:
                        raise ValueError(f"wrong compared constant or a written copy became a call: {missing}")
                if name == "inlined_default_arguments" and opt == 2:
                    helper = re.escape(report[0]["calls_by_helper"][0]["helper"].encode())
                    calls = re.findall(rb"(?<![\w.])" + helper + rb"\(", source)
                    missing = [tail for tail in (rb", 2, 50)", rb", 5, 7, true)", rb", 17, 40)") if tail not in source]
                    # The definition, five calls, and both written expressions kept.
                    if missing or len(calls) != 6 or source.count(b"/ 50 + 34 + 618") != 2:
                        raise ValueError(f"wrong constant arguments or a written expression became a call: {missing}")
                if name == "inlined_select_fallback" and opt == 2:
                    labels = [(e["owner"], e["helper"], e["depth"], e["result_count"]) for e in events]
                    owners = report[0]["calls_by_owner"]
                    if (labels != [(1, 0, 0, 1)] * 2 or owners != [
                            dict(owner=1, helper=0, arguments=1, calls=2)] or report[0]["omitted_owner_calls"]):
                        raise ValueError(f"lost argument or incorrect fallback attribution {labels} {owners}")
                    helper = re.escape(report[0]["calls_by_helper"][0]["helper"].encode())
                    if (len(re.findall(rb"\b" + helper + rb"\(\w+\.payload\)", source)) != 2
                            or b"or -0" not in source):
                        raise ValueError("lost a written fallback, a signed zero or a helper argument")
                predicted = report[0]["reconstructed_calls"]["total"]
                # Line info shows most copies before the matchers of closed helpers run.
                matched = not report[0]["reconstructed_calls"]["inlined"]
                if predicted > len(events) or opt == 2 and predicted < EXPECTED.get(name, 0):
                    raise ValueError(f"{name} O{opt}: {predicted} inferred for {len(events)} labeled calls")
                if name in {"inlined_eager_arguments", "inlined_callback_bodies", "inlined_dispatch"} and opt == 2 and matched:
                    owners = sorted((entry["caller"], callee) for entry in report[0]["engine"]["closed_helpers"]
                                    for callee in entry["committed"])
                    if owners != sorted((event["owner"], event["helper"]) for event in events):
                        raise ValueError(f"{name}: wrong callback attribution: {owners}")
                if name == "inlined_record_overrides" and opt == 2:
                    counts = [(entry["proto"], entry["calls"]) for entry in report[0]["calls_by_helper"]]
                    if (sorted(counts) != [(0, 1), (1, 2)] or b"function attach(key, value, parent)" not in source
                            or b"= buildNode(key, value)" not in source):
                        raise ValueError(f"lost constructor, caller stores or binding roles: {counts}")
                if name == "inlined_intermediate" and opt == 2 and matched:
                    choices = [(entry["caller"], m["prototype"], m["arguments"])
                               for entry in report[0]["engine"]["closed_helpers"]
                               for m in entry.get("matches", []) if m["evidence"] == "retained_intermediate"]
                    if (choices != [(1, 0, [{"kind": "eager", "ordinal": 0}]),
                                    (5, 4, [{"kind": "parameter", "slot": 1}, {"kind": "parameter", "slot": 0}])]
                            or sorted((e["owner"], e["helper"]) for e in events) != [(1, 0), (5, 4)]):
                        raise ValueError(f"wrong intermediate operands: {choices}")
                if name == "inlined_result_transport" and opt == 2 and matched:
                    choices = [(e["caller"], item["prototype"],
                                tuple(arg["slot"] for arg in item["arguments"]))
                               for e in report[0]["engine"]["closed_helpers"] for item in e.get("matches", [])
                               if item["evidence"] == "reserved_result_copy"]
                    if (sorted(choices) != [(1, 0, (1, 0)), (4, 3, (0, 1)), (7, 6, (1, 0))]
                            or sorted((e["owner"], e["helper"]) for e in events) != [(1, 0), (4, 3), (7, 6)]):
                        raise ValueError(f"wrong result transports: {choices}")
                if name == "inlined_argument_schedule" and opt == 2 and matched:
                    owners = sorted((entry["caller"], match["prototype"]) for entry in
                                    report[0]["engine"]["closed_helpers"] for match in entry.get("matches", [])
                                    if match["evidence"] == "argument_schedule")
                    if (owners != [(1, 0), (3, 2), (5, 4)] or predicted != 3
                            or sorted((e["owner"], e["helper"]) for e in events) != owners + [(14, 12)]):
                        raise ValueError(f"unexpected stripped callback choices: {owners}")
                if name == "inlined_unread_actual" and opt == 2 and matched:
                    decisions = report[0]["engine"]["closed_helpers"]
                    accepted = [(entry["caller"], match["prototype"], match["arguments"])
                                for entry in decisions for match in entry.get("matches", [])
                                if match["evidence"] == "equivalent_unread_argument"]
                    operand = {"kind": "parameter", "slot": 1}
                    tap = {"kind": "eager", "ordinal": 0}
                    if accepted != [(1, 0, [operand, tap]), (3, 2, [tap, operand]), (6, 0, [operand, tap])]:
                        raise ValueError(f"wrong unused argument effects: {accepted}")
                if name == "inlined_store_readback" and opt == 2 and matched:
                    accepted = [(e["caller"], h) for e in report[0]["engine"]["closed_helpers"] for h in e["committed"]]
                    if sorted(accepted) != [(1, 0), (3, 2), (5, 4), (7, 6), (9, 8)]:
                        raise ValueError(f"readback cut assigned to wrong body: {accepted}")
                if name == "inlined_scalar_slices" and opt == 2 and matched:
                    actions = report[0]["engine"]["closed_helpers"]
                    pairs = sorted((e["caller"], h) for e in actions for h in e["committed"])
                    # `duplicated` returns a call of `scale` beside its written twin.
                    if pairs != [(1, 0), (3, 2), (5, 4), (7, 6)] or predicted != 5 or b"return scale(" not in source:
                        raise ValueError(f"unexpected embedded calls: {pairs}")
                    if not any(e["caller"] == 10 and e["reason"] == "changed_expression" for e in actions):
                        raise ValueError("duplicate expression escaped revalidation")
                if name == "inlined_returned_closure" and opt == 2 and matched:
                    actions = report[0]["engine"]["closed_helpers"]
                    if debug < 2 and any(m["evidence"] != "closure_capture"
                                         for a in actions for m in a.get("matches", [])):
                        raise ValueError("stripped factory lacks capture evidence")
                    pairs = sorted((e["caller"], h) for e in actions for h in e["committed"])
                    if pairs != [(2, 1), (5, 4)] or predicted != 2:
                        raise ValueError(f"unexpected closure substitutions: {pairs}")
                rebuilt = work / "output.luau"
                rebuilt.write_bytes(source)
                for target in range(3):
                    compiled = work / "output.luaubc"
                    compiled.write_bytes(run([args.compiler, "--binary", "--fflags=false",
                                              f"-O{target}", "-g1", rebuilt]))
                    check_relation = (name == "captured_relations" and engine == "adaptive"
                                      and opt in (1, 2) and debug == 1)
                    if (name in {"constructor_positions", "returned_table_tree"} or check_relation) and target == opt:
                        flow = compare_dataflow(parse_chunk(raw, 1), parse_chunk(compiled.read_bytes(), 1))
                        if flow["status"] != "proved":
                            raise ValueError(f"{name} O{opt}: lost the evaluation order certificate")
                    if name in {"store_hash", "zero_hash_methods", "returned_table_tree"} and target == opt:
                        before, after = allocations(raw), allocations(compiled.read_bytes())
                        if not before or before != after:
                            raise ValueError(f"{name} O{opt} allocation changed from {before} to {after}")
                    actual = run([args.vm, compiled, driver_bc])
                    row = dict(name=name, opt=opt, target=target, debug=debug, engine=engine, calls=predicted,
                               events=events, input=digest(raw), source=digest(source),
                               expected=digest(expected), actual=digest(actual), match=expected == actual)
                    rows.append(row)
                    if expected != actual:
                        print(f"{name} {engine} O{opt} g{debug} to O{target}: {expected!r} vs {actual!r}")
    args.report.write_text(json.dumps(dict(schema=1, rows=rows), indent=2) + "\n", encoding="utf-8")
    ok = sum(row["match"] for row in rows)
    print(f"Helper semantics: {ok}/{len(rows)} observations matched")
    return int(ok != len(rows))


if __name__ == "__main__":
    raise SystemExit(main())
