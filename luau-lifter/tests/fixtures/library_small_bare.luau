-- The function of `library_small.luau` in a script that loads no other.
local Sizes = shared.Sizes

local function spread(crates, gap, ...)
	local places = { ... }
	for at = 1, #crates do
		places[crates[at]] = Sizes.of(crates[at]) + 2 * at * gap
	end
	return places
end

return spread
