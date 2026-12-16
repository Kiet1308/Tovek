local announce = require(script.Parent.announce)
local message = "This method is deprecated. Please update your code."

local function wrap(target)
    local result = {}
    function result.run(...)
        announce(message)
        return target.run(...)
    end
    return result
end

return wrap
