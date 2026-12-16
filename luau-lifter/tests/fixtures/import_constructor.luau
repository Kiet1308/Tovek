local class = {}
class.kind = "Clock"
class.name = "Local"
class.ticks = 0

local meta = table.freeze({ __index = class })

return function(read)
    local entry = table.freeze({
        name = read("first"),
        ticks = read("second"),
    })
    return entry, meta
end
