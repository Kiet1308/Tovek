-- `local alias = index` takes no register: neither is assigned again, and
-- the two names stand for one value. The copy made of it below is then no
-- reason to take the variable of the `for` for another variable.
local function walk(limit)
	for index = 3, limit do
		while ready() do
		end
		repeat
			count += 1
			local alias = index
			local first, second, third = alias
		until count >= limit
	end
end
return walk
