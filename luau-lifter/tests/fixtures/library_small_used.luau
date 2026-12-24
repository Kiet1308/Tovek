-- `library_small.luau` in a game, which keeps the other module elsewhere.
local Sizes = require(game:GetService("ReplicatedStorage"):WaitForChild("Shared").Sizes)

local function spread(crates, gap, ...)
	local places = { ... }
	for at = 1, #crates do
		places[crates[at]] = Sizes.of(crates[at]) + 2 * at * gap
	end
	return places
end

return spread
