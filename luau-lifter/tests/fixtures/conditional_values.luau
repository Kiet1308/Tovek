-- Each arm must run only when selected and be adjusted to one value.
-- A choice inside another call may not move the earlier argument.
local function pick(test, yes, no)
    return if test() then yes() else no()
end

local function held(test, yes, no)
    local result = if test() then yes() else no()
    return result, result
end

local function vararg(test, no, ...)
    return if test then ... else no()
end

local function nested(test, read, yes, no, consume)
    return consume(read(), if test() then yes() else no())
end

local function size(str, length)
    local len = if length then math.min(#str, length) else #str
    return len, len + 4
end

local function shared(test, second, yes, no, other)
    local result
    if test() then
        result = other()
    elseif second() then
        result = yes()
    else
        result = no()
    end
    return result
end

return {
    pick = pick, held = held, vararg = vararg, nested = nested,
    size = size, shared = shared,
}
