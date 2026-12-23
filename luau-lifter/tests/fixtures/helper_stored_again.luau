-- A closure stores another function in `twice`, and another table in `Tools`: code like
-- that of the first one is no call of it, and Luau copies no function that is in a
-- variable something stores in.
-- luau-compile --binary -O2 -g0
local twice = function(value)
	return value * 2 + Offset.Size
end
local function change(new)
	twice = new
end
change(print)
local function use(value)
	local size = value * 2 + Offset.Size
	Emit(size)
	return twice(size)
end
On.x:Connect(use)
local Tools = { half = function(value) return value / 2 - Offset.Size end }
local function swap(new) Tools = new end
swap(get(1))
local function other(value)
	local size = value / 2 - Offset.Size
	Emit(size)
	return Tools.half(size)
end
On.y:Connect(other)
