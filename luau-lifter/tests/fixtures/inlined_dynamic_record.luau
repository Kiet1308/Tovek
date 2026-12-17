local function point(x, y)
    return {x = x, y = y}
end
local function append(out, i, height)
    if height == nil then height = 7 end
    out[i] = point(i * 1.5 - 3, height)
end
local function project(out, value)
    out[1] = point(value * 0.5, -0.0)
end
local function pair(out, a, b)
    out[1] = point(a * 2, b + 3)
end
local function manual(out, value)
    out[1] = {x = value * 0.5, y = -0.0}
end
local function holes(out, value)
    out[1] = {x = value, z = 0}
end
local function reversed(x, y)
    return {y = y, x = x}
end
local function alternate(out, a, b)
    out[1] = reversed(a * 2, b + 3)
end
return {
    point = point, append = append, project = project, pair = pair,
    manual = manual, holes = holes, reversed = reversed, alternate = alternate,
}
