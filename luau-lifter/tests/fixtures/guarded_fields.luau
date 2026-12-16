local meta = {}

local function new(initial, rate, limit)
    local self = setmetatable({
        Current = initial,
        Target = initial,
        Direction = if typeof(initial) == "number" then initial * 0 else initial.direction,
        Rate = rate,
        Limit = if limit ~= nil then limit else math.huge,
    }, meta)
    return self
end

local function changed(first, last, fallback, active)
    return {
        Current = first,
        Target = last,
        Limit = if active ~= nil then fallback else active,
    }
end

return { new = new, changed = changed, meta = meta }
