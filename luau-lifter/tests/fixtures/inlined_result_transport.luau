local function reduce(initial, limit)
    local total = initial
    for i = 1, limit do total += i end
    return total
end
local function sum(a, b)
    local result = reduce(b, a)
    return result
end
local function standalone(a, b)
    local x = b
    for j = 1, a do x += j end
    return x
end
local function replace(value, fallback)
    local current = value
    if current < 0 then current = fallback end
    return current
end
local function choose(a, b)
    local result = replace(a, b)
    return result
end
local function manual(a, b)
    local current = a
    if current < 0 then current = b end
    return current
end
local function tick(cb, value)
    cb(value)
    cb(value + 1)
    return value
end
local function track(x, sink)
    local result = tick(sink, x)
    return result
end
local function separate(x, sink)
    sink(x)
    sink(x + 1)
    return x
end
local function reverse(x, sink)
    sink(x + 1)
    sink(x)
    return x
end
return {
    reduce = reduce, sum = sum, standalone = standalone, replace = replace,
    choose = choose, manual = manual, tick = tick, track = track,
    separate = separate, reverse = reverse,
}
