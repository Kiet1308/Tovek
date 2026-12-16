local task = nil
local TweenService = game:GetService("TweenService")
local Types = require(script.Types)

local function pair(callback)
    local unused = nil
    local value, nextValue = callback()
    return value, nextValue
end

return pair
