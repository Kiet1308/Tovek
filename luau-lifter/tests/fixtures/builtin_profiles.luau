local function absolute(value)
    return (math.abs(value))
end

local function split(value)
    return (math.modf(value))
end

local function append(sink, value)
    sink((math.max(1, value)))
end

return absolute, split, append
