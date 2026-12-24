-- `weigh` sees what is in `total` while the sum is worked out, and what is left in
-- it if that fails.
local total = 5

local function weigh(item)
	report(total, item)
	return item.weight
end

local function weights(list)
	total = 0 + weigh(list[1]) + weigh(list[2]) + weigh(list[3])
	return total
end

return weights
