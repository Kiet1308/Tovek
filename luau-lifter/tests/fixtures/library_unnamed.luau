--!strict
-- A library whose large function has no name. The other one is called like one of
-- `library_of_mine.luau`, but too small to tell.
local Sizes = require(script.Parent.Sizes)
local Crates = {}

function Crates:find(wanted)
	return self[wanted]
end

Crates.small = function(crates, limit)
	local chosen = {}
	for _, crate in ipairs(crates) do
		if Sizes.of(crate) <= limit then
			table.insert(chosen, crate)
		end
	end
	return chosen
end

return Crates
