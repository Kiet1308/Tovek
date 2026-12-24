-- Nothing in the function reads `state` again, only closures do. Luau makes the
-- frame of the last call of the helper right in its register.
local function plain()
	return Zeta(false, 1)
end

local function nested()
	return Zeta(false, Object:step(nil))
end

return function(state, other)
	Shared.state = function()
		return state
	end
	if not state then
		state = plain()
	end
	Shared.other = function()
		return other
	end
	if not other then
		other = nested()
	end
end
