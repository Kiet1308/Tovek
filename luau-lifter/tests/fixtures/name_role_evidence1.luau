local Package = script.Parent.Parent
local first = require(Package.Sources.First)
local second = require(Package.Sources.Second)

local class = {}
class.a = first
class.b = second
local METATABLE = table.freeze({ __index = class })

local function duration(info)
    if info.RepeatCount < 0 then
        return 0
    end
    return info.DelayTime + info.Time * (if info.Reverses then 2 else 1)
end

local function ambiguous(data)
    return data.RepeatCount, data.DelayTime, data.Reverses, data.UserInputType, data.KeyCode
end

return { meta = METATABLE, duration = duration, ambiguous = ambiguous }
