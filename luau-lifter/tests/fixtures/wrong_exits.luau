-- Copies of a function with a `return` in a loop, for the checks of jumps past
-- code (engine/check/tests.rs). Compiled with -O2 -g1; the copy is not put back.
local function first(list, other)
	for _, v in list do
		if v.id then
			return v
		end
	end
	other()
	return nil
end
return function(list, other, f)
	local found = first(list, other)
	f(found, found)
end
