local function count(items, accept)
    local n = 0
    for key, value in pairs(items) do
        if accept(key, value) then
            n += 1
        end
    end
    return n
end

local function range(start, limit, stride, choose)
    local result = 0
    for i = start, limit, stride do
        if choose(i) then
            result += i
        end
    end
    return result
end

local function bounds(items)
    local low = items[1]
    local high = items[1]
    local sum = 0
    for i = 1, #items do
        local value = items[i]
        if value < low then low = value end
        if high < value then high = value end
        sum += value
    end
    return low, high, sum
end

local function previous(items, visit)
    local state = false
    for _, value in ipairs(items) do
        local old = state
        if value then
            state = value
        end
        visit(old, state)
    end
    return state
end

return {count = count, range = range, bounds = bounds, previous = previous}
