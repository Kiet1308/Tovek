local defaults = {
    -- These keys are deliberately explicit.
    ["showNames"] = false,
    ["showTime"] = false,
    ["showDepth"] = false,
    ["showCount"] = false,
}

local keys = {}
for k in pairs(defaults) do
    table.insert(keys, k)
end

local class = {}
class.kind = "sample"
class.cycle = "fixed"
class.state = "ready"

local frozen = table.freeze({ __index = class })

local function apply(self, service, target)
    self.enabled = if target then service:allows(target) else false
    return self.enabled
end

return { apply = apply, defaults = defaults, keys = keys, frozen = frozen }
