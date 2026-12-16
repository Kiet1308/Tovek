local function fold(start, limit, stride, initial)
    local total = initial
    for i = start, limit, stride do
        total += i
    end
    return total
end

local function run(value, last, first, step)
    local result = fold(first, last, step, value)
    return result
end

local function reversed(value, last, first, step)
    local result = value
    for i = first, last, step do
        result = i + result
    end
    return result
end

local function different(value, last, first, step)
    local result = value
    for i = first, last, step do
        result -= i
    end
    return result
end

local function keep(value, last, first, step)
    local total = value
    for i = first, last, step do
        total += i
    end
    return total, value
end

return { fold = fold, run = run, reversed = reversed, different = different, keep = keep }
