local function transform(values, convert)
    local out = table.create(#values)
    for index, value in values do
        out[index] = convert(value)
    end
    return out
end

local function collect(values, depth)
    local limit = if type(depth) == "number" then depth else 1
    local out = table.create(#values)
    local function visit(items, level)
        for _, value in items do
            if type(value) == "table" and level < limit then
                visit(value, level + 1)
            else
                table.insert(out, value)
            end
        end
    end
    visit(values, 0)
    return out
end

local function pipeline(values, convert)
    return collect(transform(values, convert))
end

return { collect = collect, pipeline = pipeline, transform = transform }
