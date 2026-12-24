-- What `a` was when `take` is called, twice in one table, beside `first` as it is then.
-- Compiled with `--binary -O2 -g0`.
return function(first)
	function store()
		first = 1
	end
	local a = first
	take((first), { a, a })
end
