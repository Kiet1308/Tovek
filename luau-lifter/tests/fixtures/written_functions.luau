-- Functions in functions, and what they take. Compiled with
-- `luau-compile --binary -O1 -g1`.
local count = 0
local function step(by)
	if by > 0 then
		return step(by - 1)
	end
	count += 1
	return function()
		return count, by, step
	end
end

local plain = function() return debug.info(1, "n") end

return step, plain, { plain = function() end, step = step }
