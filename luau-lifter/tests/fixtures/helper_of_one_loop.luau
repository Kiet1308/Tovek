-- Luau copied the first function to its one call: nothing uses it any more. -O2 -g0.
local function gcd(a, b)
	while b ~= 0 do
		a, b = b, a % b
	end
	return a
end

return function(width, height)
	local shared = gcd(width, height)
	report(shared, width / shared, height / shared)
end
