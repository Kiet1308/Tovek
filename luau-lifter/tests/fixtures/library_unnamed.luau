--!strict
-- A library of one function without a name.
local Sizes = require(script.Parent.Sizes)

return function(crates, limit)
	local chosen = {}
	for _, crate in ipairs(crates) do
		if Sizes.of(crate) <= limit then
			table.insert(chosen, crate)
		end
	end
	return chosen
end
