local function numeric(start, finish, visit, stop)
    for i = start, finish do
        if stop(i) then break end
        if i % 2 == 0 then continue end
        visit(i)
    end
end
local function generic(items, visit)
    for i, value in ipairs(items) do
        if not value then continue end
        visit(i, value)
        if value == "end" then break end
    end
end
local function nested(rows, hit)
    for _, row in ipairs(rows) do
        for _, item in ipairs(row) do
            if hit(item) then break end
        end
        hit("next")
    end
end
local function skip(values, visit)
    for i, v in ipairs(values) do
        if v == 0 then continue end
        if v < 0 then break end
        visit(i, v)
    end
    visit("done")
end
local function conditional(test, stop, defer, visit)
    while test() do
        if stop() then break end
        if defer() then continue end
        visit()
    end
end
return { numeric = numeric, generic = generic, nested = nested, skip = skip, conditional = conditional }
