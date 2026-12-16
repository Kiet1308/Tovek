local function project(x, y, z)
    return z, nil, x, y
end

local function read(a, b, c, d)
    local first, hole, third, fourth = project(d, a, c)
    return first, hole, third, fourth
end

local function written(a, b, c, d)
    return c, nil, d, a
end

return { project = project, read = read, written = written }
