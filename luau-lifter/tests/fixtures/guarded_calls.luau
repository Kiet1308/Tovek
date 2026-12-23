-- `luau-compile` 0.751, -O1 -g1, then run by the VM of 0.751 with its inliner
-- (Inliner/src/JitInliner.cpp) and written out as the VM had it at the end:
-- every hot call has a guard and a copy of the function beside it.
-- guarded_calls_folded.luaubc is the same with LuauBytecodeFold and
-- LuauBytecodeSlotAlloc: the VM worked with the constants in the copies.
local function area(width, height)
	if width > height then
		return width * height
	end
	return width + height, "tall"
end

local function pick(list, wanted)
	for index, item in list do
		if item == wanted then
			return index
		end
	end
	return nil
end

local function total(first, ...)
	local sum = first
	for _, value in { ... } do
		sum += value
	end
	return sum, first
end

local function counter(start)
	local count = start
	return function()
		count += 1
		return count
	end
end

local Shape = {}
Shape.__index = Shape

function Shape.scale(self, by, name)
	local size = self.size * by
	if name then
		self.name = string.upper(name)
	end
	return size + 1
end

function Shape.twice(self, by)
	return (self:scale(by) + self:scale(2))
end

local function measure(shape, list)
	local small, kind = area(shape.size, 4)
	print(small, kind)
	local at = pick(list, "b") or 0
	if area(at, 1) then
		at += total(at, 1, 2)
	end
	local sum, first = total(3)
	print(sum, first, counter(sum)())
	for _ = 1, 2 do
		shape:scale(2, "x")
	end
	return shape:twice(at) + shape.size
end

local shape = setmetatable({ size = 3 }, Shape)
for _ = 1, 4 do
	print(measure(shape, { "a", "b" }), shape.name)
end
return Shape
