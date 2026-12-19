local base = require(script.Base)
local class = {}
setmetatable(class, { __index = base.Class })
function class:Update(x)
	return x
end
local METATABLE = table.freeze({ __index = class })
function class.new(x)
	return setmetatable({ x = x }, METATABLE)
end
return class
