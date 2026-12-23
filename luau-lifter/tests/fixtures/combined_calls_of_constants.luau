local function negate(item)
	return not item
end
local function never(value)
	return negate(-1)
end
print({ k = negate(false), 1 })
never(100)
