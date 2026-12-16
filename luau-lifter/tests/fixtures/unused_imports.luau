local Types = require(script.Parent.Types)
local TweenService = game:GetService("TweenService")
require(script.Parent.Bootstrap)

local function label(value: Types.Item)
    return value.name
end

return label
