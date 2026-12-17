local function point(x, y)
    return {x = x, y = y}
end
local function buildNode(key, value)
    return {
        key = key,
        value = value,
        parent = nil,
        enabled = false,
        weight = 0,
        origin = point(0, 0),
    }
end
local function attach(key, value, parent)
    if parent and key:compareTo(parent.key) == 0 then
        return parent
    end
    local node = buildNode(key, value)
    node.parent = parent
    node.enabled = true
    node.weight = 20
    return node
end
local function direct(key, value, parent)
    local node = {
        key = key, value = value, parent = nil,
        enabled = false, weight = 0, origin = {x = 0, y = 0},
    }
    node.parent = parent
    node.enabled = true
    node.weight = 20
    return node
end
local function computed(key, value, callback)
    local node = buildNode(key, value)
    node.weight = callback(node)
    return node
end
return {attach = attach, direct = direct, computed = computed, buildNode = buildNode, point = point}
