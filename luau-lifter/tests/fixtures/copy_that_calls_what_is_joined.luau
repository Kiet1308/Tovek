-- The copy calls a parameter that closures share, where the ways of an `if` meet and
-- nothing reads it by itself. Compiled with `--binary -O2 -g1`.
return function(ready, report)
	return pcall(function(list)
		local function give(first)
			return first, list(false)
		end
		if not ready then
			list = 1
		end
		local first = give(7)
		return give
	end, report)
end
