local Util = require(script.Parent.Util)

-- The predicate is kept where it is one, and replaced where it is not.
local function count(array, predicate)
	local counter = 0
	predicate = if type(predicate) == "function" then predicate else Util.func.truthy
	for index, value in ipairs(array) do
		if predicate(value, index, array) then
			counter += 1
		end
	end
	return counter
end

-- Tested for itself, the choice is `or` and `and`.
local function scale(data, size, unit)
	data = if data then data else {}
	size = if size then size * 2 else size
	unit = if unit == unit then unit else Vector3.new(1, 0, 0)
	data.size = size
	data.unit = unit
	return data
end

print(count({ 1, false, 3 }), count({ 1, 2, 3 }, function(value)
	return value > 1
end))
local scaled = scale(nil, 4, 0 / 0)
print(scaled.size, scaled.unit, scale({ kept = true }, nil, 2).kept)
return { count, scale }
