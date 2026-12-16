local function make(keys)
    local messages = {}
    messages[keys.a] = "first"
    messages[keys.b] = "second"
    messages["default"] = "last"
    return messages
end

local function dotted(keys)
    local messages = {}
    messages[keys.a] = "first"
    messages[keys.b] = "second"
    messages.default = "last"
    return messages
end

return { make = make, dotted = dotted }
