-- Separate exact result adjustment from argument evaluation.
local function forward(callback, amount) return callback(amount + 2) end local function first(run, n) local value = forward(run, n) return value end
local function scalar(cb, x) return (cb(x)) end local function fixed(tap, value) return scalar(tap, value) end
local function logSteps(step, item) step(item) step(item + 1) return item end local function steps(record, n) local out = logSteps(record, n) return out end
local function finish(value, apply) return apply(value) + 3 end local function feed(read, write, n) local out = finish(read(n), write) return out end
local function fallback(flag, other) return flag or other end local function defaulted(input) local out = fallback(input, 37) return out end
local function restrict(flag, limit) return flag and limit end local function gated(signal) local out = restrict(signal, 17) return out end
local function measure(seq) return #seq end local function width(items) local out = measure(items) return out end
local function manual(run, n) local value = run(n + 2) return value end
local function open(call, n) return call(n) end
local function otherOrder(record, n) record(n+1) record(n) return n end
return {
    forward = forward, first = first, scalar = scalar, fixed = fixed, logSteps = logSteps,
    steps = steps, finish = finish, feed = feed, fallback = fallback, defaulted = defaulted,
    restrict = restrict, gated = gated, measure = measure, width = width,
    manual = manual, open = open, otherOrder = otherOrder,
}
