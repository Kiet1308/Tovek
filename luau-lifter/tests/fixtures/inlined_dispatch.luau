-- A matching marker must have the same import path and fallback operands.
local function magnitude(x) return math.abs(x) end local function absolute(n) local a = magnitude(n) return a end
local function split(y) return math.modf(y / 2) end local function integral(v) local a = split(v) return a end
local function clamp(x, y) return math.max(0, math.min(y, x)) end local function clamped(a, b) local result = clamp(a, b) return result end
local function tag(key) return key .. "!" end local function label(obj) local result = tag(obj.name) return result end
local function difference(first, second) return second - first end local function both(obj, i, read) local result = difference(obj[i], read(obj)) return result end
local function manual(n) local a = math.abs(n) return a end
local function opposite(obj, i, read) local result = read(obj) - obj[i] return result end
return {
    magnitude = magnitude, absolute = absolute, split = split, integral = integral,
    clamp = clamp, clamped = clamped, tag = tag, label = label,
    difference = difference, both = both, manual = manual, opposite = opposite,
}
