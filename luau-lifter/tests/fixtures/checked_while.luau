local function move(node)
    while node.child do
        node = node.child
    end
    return node
end

local function seek(root, key)
    local node = root
    while node do
        local found = node[key]
        if found ~= nil then
            return found
        end
        node = node.next
    end
    return nil
end

local function accumulate(limit, step)
    local n = 0
    local total = 0
    while n < limit do
        total += step(n)
        n += 1
    end
    return total, n
end

local function each(test, action)
    while test() do
        action()
    end
end

return { move = move, seek = seek, accumulate = accumulate, each = each }
