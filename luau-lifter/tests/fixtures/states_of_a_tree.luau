-- Every arm says which comes next, so none leaves the number as it was.
local function two(p)
	local state = 1
	while state ~= 0 do
		if state == 1 then
			report("first", p)
			state = 2
		else
			report("second", p)
			state = 0
		end
	end
end

-- The arm is searched for like a word in a dictionary.
local function search(p)
	local state = 3
	while state ~= 0 do
		if state <= 2 then
			if state <= 1 then
				report("last", p)
				state = 0
			else
				p += 1
				state = if p > 10 then 1 else 4
			end
		elseif state <= 3 then
			report("begin", p)
			state = 4
		else
			report("more", p)
			state = 2
		end
	end
	return p
end

return two, search
