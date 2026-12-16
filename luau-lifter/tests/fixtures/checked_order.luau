local function greater(read)
    return read("left") > read("right")
end

local function atLeast(a, b, yes, no)
    if a.score >= b.score then
        return yes()
    end
    return no()
end

local function less(read)
    return read("first") < read("last")
end

local function negative(a, b)
    return not (a.limit >= b.limit)
end

local function packed(list, count)
    return function()
        return table.unpack(list, 1, count)
    end
end

local function current(list)
    return function()
        return table.unpack(list, 1, list.n)
    end
end

return { greater = greater, atLeast = atLeast, less = less, negative = negative,
    packed = packed, current = current }
