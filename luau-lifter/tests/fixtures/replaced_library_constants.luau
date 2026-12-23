local counted = 0
local function argument() counted += 1; return 1 end
local function identity(value) return value end
local function absolute(value) return (math.abs((identity(value)))) end
return function(value)
	local largest = math.max(argument(), 2)
	return largest, absolute(-3), absolute(value)
end
