-- Luau makes the table that a copied function returns right in the variable, where
-- closures see it before it is full. Compiled with `--binary -O2 -g0`.
local function step(from)
	return { from, from + 1, k = from }
end

return function(ready, report)
	local state = nil
	while ready(step) do
		-- The closure of the turn before has it already when this raises.
		state = step(nil)
		report(function()
			return state
		end)
		-- Nobody made this one for a function.
		report({ 1, 2, k = 1 })
	end
end
