-- The VM walks through the table by itself in `walks`, and calls `next` in `calls`.
-- What the loop stores comes up in another order then, or not at all.
local function walks(list, count)
	for key in next, list do
		count += 1
		list[key * 7 + 100] = count
	end
	return count
end

local function calls(list, count)
	for key in next, list, nil do
		count += 1
		list[key * 7 + 100] = count
	end
	return count
end

return walks, calls
