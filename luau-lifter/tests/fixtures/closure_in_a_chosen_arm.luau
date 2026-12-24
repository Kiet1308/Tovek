-- A closure in one arm shares a variable, and in the other arm its register is
-- written where no closure has it yet. Compiled with `--binary -O1 -g0`.
return function(item)
	local count = get()
	if item < limit then
		local function store()
			count = limit
		end
		item = store(item)
	else
		count, item = count
	end
	take(item)
end
