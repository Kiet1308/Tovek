-- `x + t.SomeField` reads `x` behind `__index`, which stores in it. The code is
-- that of `sum`, but a call would read `x` first.
-- luau-compile --binary -O2 -g0
local x = 1
local t = setmetatable({}, {
	__index = function()
		x += 1
		return 5
	end,
})
local function sum(value)
	return value + t.SomeField
end
print(sum(1), sum(2))
local y = x + t.SomeField
print(y)
