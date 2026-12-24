-- A `return` of what a loop makes is no jump out of two loops to another one that
-- gives the same register. Compiled with `--binary -O1 -g0`.
return function(first, ready)
	for i = 0, 1 do
		for _ in first do
			ready()
			return i
		end
	end
	local list, other = {}, {}
	ready(list, other)
	return true
end
