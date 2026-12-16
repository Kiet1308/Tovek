local function visit(values, emit)
    for k, v in values do
        emit("direct", k, v)
    end
    for k, v in pairs(values) do
        emit("pairs", k, v)
    end
    for k, v in next, values do
        emit("next", k, v)
    end
    for i, v in ipairs(values) do
        emit("ipairs", i, v)
    end
end

local function custom(iter, emit)
    for key, value in iter() do
        emit(key, value)
    end
end

local function explicit(iter, emit)
    for key, value in iter(), nil, nil do
        emit(key, value)
    end
end

local function range(bound, emit)
    for i = bound(1), bound(2), bound(3) do
        emit(i)
    end
end

local function grid(rows, cols, emit)
    for i = 1, rows do
        for j = 1, cols do
            if i ~= j then
                emit(i, j)
            end
        end
    end
end

local function sum(values)
    local total = 0
    for _, n in ipairs(values) do
        total += n
    end
    return total
end

return {visit = visit, custom = custom, explicit = explicit, range = range, grid = grid, sum = sum}
