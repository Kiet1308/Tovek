-- What stands around the last value of a call, a list or a `return`.
-- Compiled with `luau-compile --binary -O1 -g1`.
local shared = 1
local function bump()
	shared += 10
	return shared, 2
end

local function one(a)
	return a
end
local function two(a, b)
	if a then return b, a end
	return a
end

function arguments(value)
	print((value()))
	print(value())
	one((value()))
	two((value()))
	two(value, (value()))
	print((one(value)))
	print((two(value)))
	return (value())
end

function libraries(value)
	print((tostring(value)))
	print((value:gsub("a", "b")))
	print((math.abs(value)))
	math.rad((value:Get("Angle")))
	print((("a"):rep(3)))
	print((`a{value}`))
	print(`{value}: {value.x}`)
	return (setmetatable({}, value))
end

function order()
	local late = math.max(shared, (bump()))
	local open = math.max(shared, bump())
	return late, open, math.max(shared, bump() + 0)
end

function lists(...)
	return { (...) }, { ... }, (...)
end

function prefixes(value)
	value().x = 1
	value():y():z()
	return value().x[value()], ("a"):rep(2), #value()
end
