local function report(x, y, sink)
    if x ~= nil then
        if x == 11 then
            sink("eleven")
        else
            sink("other")
        end
    else
        sink("missing")
    end
    if y and x == 11 then
        sink("both")
    end
    sink("end")
end

local function order(a, b)
    if a < b then
        return "lt"
    end
    if not (a <= b) then
        return "not-le"
    end
    return "le"
end

local function chosen(flag, left, right)
    local item
    if flag then
        item = left()
    else
        item = right()
    end
    return item, item
end

local function compare(a, b)
    return a < b, a == b
end

local function default(flag, value, get)
    if flag then
        value = get()
    end
    return value
end

local function same(a, b, get)
    if a == nil then
        a = get()
        return a == b
    end
    return a == b
end

return {report = report, order = order, chosen = chosen, compare = compare, default = default, same = same}
