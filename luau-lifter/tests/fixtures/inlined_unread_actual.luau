local function raised(x, extra)
    return x + 3
end
local function trailing(tap, x, y)
    local sum = raised(x, tap(y))
    return sum
end
local function lowered(extra, x)
    return x - 7
end
local function leading(tap, x, y)
    local difference = lowered(tap(y), x)
    return difference
end
local function separate(tap, x, y)
    tap(y)
    local sum = raised(x)
    return sum
end
local function assigned(tap, x, y)
    local unused = tap(y)
    local sum = raised(x)
    return sum
end
local function excess(tap, x, y)
    local sum = raised(x, nil, tap(y))
    return sum
end
local function manual(tap, x, y)
    local unused = tap(y)
    return x + 3
end
return {
    raised = raised, trailing = trailing, lowered = lowered, leading = leading,
    separate = separate, assigned = assigned, excess = excess, manual = manual,
}
