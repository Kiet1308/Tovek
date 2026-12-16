local function pack(read, ...)
    local record = {
        first = read("a"),
        count = 3,
        none = nil,
        last = read("b"),
    }
    local result = { record, nil, (read("one")), read("tail") }
    local rest = { "start", ... }
    return record, result, rest
end

local function mutate(write)
    local state = { value = 0, count = 2 }
    state.value = write(state)
    state.next = state
    return state
end

local function keyed(read)
    local result = {
        ["alpha"] = false,
        ["beta"] = read("beta"),
        ["gamma"] = nil,
        ["delta"] = read("delta"),
    }
    result.gamma = read("gamma")
    return result
end

return {pack = pack, mutate = mutate, keyed = keyed}
