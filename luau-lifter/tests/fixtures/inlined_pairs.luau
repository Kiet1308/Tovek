local function swap(a, b)
    return b, a
end

local function bundle(first, second, third, fourth)
    local x, y = swap(first, second)
    local z, w = swap(third, fourth)
    return x, y, z, w
end

local function handwritten(first, second, third, fourth)
    return second, first, fourth, third
end

return { swap = swap, bundle = bundle, handwritten = handwritten }
