--!strict
-- A library of one small function: `library/tests.rs` makes a table of it.
local Sizes = require(script.Parent.Sizes)

local function spread(crates, gap, ...)
	local places = { ... }
	for at = 1, #crates do
		places[crates[at]] = Sizes.of(crates[at]) + 2 * at * gap
	end
	return places
end

return spread
