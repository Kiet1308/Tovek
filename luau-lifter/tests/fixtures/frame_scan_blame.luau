local function throw(msg)
	local s = 1
	repeat
		s += 1
	until debug.info(s, "s") ~= debug.info(1, "s")
	if warn then
		error(msg, s)
	else
		print(msg)
	end
end

local function scale(v, k)
	return v.x * k + v.y * k
end

local M = {}

function M.area(a, b)
	if a == nil then
		throw("no a")
	end
	return scale(a, 2) + scale(b, 3)
end

return M
