-- Two results of a call for one variable, which closures share, or for one upvalue: both
-- are stored, and which one stays no `a, a = f()` of ours would say.
-- `luau-compile --binary -O2 -g1`.
local kept

local function shared(load, count)
	local function add()
		count += 1
		return count
	end
	count, count = load()
	load(add, count)
	return count
end

local function above(load, first)
	kept = load(first)
	kept, kept = load(first)
	return function()
		return kept
	end
end

return shared, above
