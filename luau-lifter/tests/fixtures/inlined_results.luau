local function send(target, value)
    return target:send(value)
end

local function onlyFirst(target, value)
    local first = send(target, value)
    return first
end

local function choose(active, value)
    return active and value or 31
end

local function observe(active, callback, x)
    local first = choose(active, callback(x))
    return first
end

local function optional(x, upper)
    if upper then
        return x + 4
    end
    return x - 3
end

local function lower(x)
    local value = optional(x)
    return value
end

return { send = send, onlyFirst = onlyFirst, choose = choose, observe = observe, optional = optional, lower = lower }
