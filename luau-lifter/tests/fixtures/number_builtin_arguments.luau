-- Compiled at -O2, where Luau inlines `half` and gives a builtin that takes
-- one number one value of its argument, parenthesized in the source or not.
local function half(value)
	return value / 2
end

local function extent(frame, axis, list)
	-- One number each: the parentheses of the bytecode say nothing.
	local along = math.abs(frame.RightVector:Dot(axis)) * half(frame.Size.X)
	local angle = math.rad(frame:GetAttribute("Angle"))
	local bounded = math.clamp(along, 0, list:Limit())
	-- These tell no value from `nil`, or take every value there is.
	local text = tostring((list:First()))
	local kind = type((list:First()))
	local most = math.max((list:Sizes()))
	return along, angle, bounded, text, kind, most
end

return extent
