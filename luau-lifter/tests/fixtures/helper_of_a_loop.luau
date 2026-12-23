-- Code like a function that was made in a loop, behind that loop: no name for it is
-- there. In front of the end of the loop its calls come back.
-- luau-compile --binary -O2 -g0
local n = 0
repeat
	n += 1
	local function twice(value) return value * 2 + Offset.Size end
	Emit(twice(n))
	On.y:Connect(function() return twice(3) end)
until n >= 2
On.x:Connect(function(value)
	local size = value * 2 + Offset.Size
	Emit(size)
	return size
end)
for i = 1, 2 do
	local function half(value) return value / 2 + Offset.Size end
	Emit(half(i))
	while Alpha() do
		On.y:Connect(function(x) Emit(half(x)) end)
	end
end
On.x:Connect(function(value)
	local size = value / 2 + Offset.Size
	Emit(size)
	return size
end)
local size = n * 2 + Offset.Size
Emit(size)
