--!native
-- Compiled with `luau-compile --binary -O1 -g1`.
@native
local function fast(value: vector, other: buffer)
	local scaled = value * 2
	print(scaled)
	return scaled, other
end
return fast
