local OFFSET = 618

local function noise(x, y, z, seed, scale, raw)
    local seed = seed or 0
    local scale = scale or 1
    if not raw then
        return math.noise(x / scale + seed * 17 + OFFSET, y / scale - OFFSET, z / scale - seed * seed) * 0.5 + 0.5
    else
        return math.noise(x / scale + seed * 17 + OFFSET, y / scale - OFFSET, z / scale - seed * seed)
    end
end

return function(x, y, z, seed)
    local low = noise(x, y, z, 2, 50)
    local turbulent = noise(x + noise(x, 0, z, 5, 7, true) * 10, 0, z, 17, 40)
    local plain, varied = noise(x, y, z), noise(x, y, z, seed, 50)
    local written = math.noise(x / 50 + 34 + OFFSET, y / 50 - OFFSET, z / 50 - 4) * 0.5 + 0.5
    local other = math.noise(x / 50 + 34 + OFFSET, y / 50 - OFFSET, z / 50 - 5) * 0.5 + 0.5
    return low, turbulent, plain, varied, written, other
end
