-- `luau-compile` 0.751, -O1 -g1, then run by the VM of 0.751 with its inliner,
-- LuauBytecodeFold and LuauBytecodeSlotAlloc: of loops that always leave on
-- their first turn, the VM threw away the step or the body.
local function half(value)
	return value / 2
end

local function first(list, from)
	local seen = 0
	for index = from, 9 do
		for other = index, 9 do
			seen += half(other)
			break
		end
		break
	end
	for _, value in list do
		if value then
			print(half(value))
		end
		break
	end
	for _ in list do
		break
	end
	for index = 1, #list do
		if half(index) == 1 then
			return seen, "early"
		else
			break
		end
	end
	return seen + half(seen)
end

for turn = 1, 4 do
	print(first({ 6, 8 }, turn))
end
