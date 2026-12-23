-- `luau-compile` 0.751, -O1 -g1, then run by the VM of 0.751 with its inliner.
-- `Library` is what another script gave back, and the VM copied its functions
-- here too:
--     local function lerp(from, to, by) return from + (to - from) * by end
--     local function sign(x) if x < 0 then return -1 end return 1 end
--     return { lerp = lerp, sign = sign }
-- `plain` is made by a function that stands below the one with the copy of it.
local function apply(change, value)
	local sum = 0
	for step = 1, 3 do
		sum += change(value + step)
	end
	return sum
end

local function make(scale)
	local function plain(value)
		if value > 2 then
			return value * 2
		end
		return value
	end
	return plain, function()
		return scale
	end
end

local function move(from, to)
	local at = Library.lerp(from, to, 0.5)
	return at * Library.sign(at)
end

local change = make(1)
for turn = 1, 4 do
	print(apply(change, turn), move(turn, -8))
end
