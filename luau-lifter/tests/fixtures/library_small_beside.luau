-- `library_small.luau`, but not alone.
local Sizes = require(script.Parent.Sizes)

local function spread(crates, gap, ...)
	local places = { ... }
	for at = 1, #crates do
		places[crates[at]] = Sizes.of(crates[at]) + 2 * at * gap
	end
	return places
end

local function show(list)
	print("crates and where they stand:", #list, list[1], list[#list])
end

show(spread(workspace.Crates:GetChildren(), 12))
show(spread(workspace.Boxes:GetChildren(), 4))
