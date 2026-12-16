local function makePoint(x, y)
    return { y = y, x = x }
end

local function points()
    local a = makePoint(1, 2)
    local b = makePoint(-3, 4)
    local c = { y = 4, x = -3 }
    return a, b, c
end

return { makePoint = makePoint, points = points }
