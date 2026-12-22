-- Luau copies a variable that is stored later, the arguments of a function it
-- copies into another, and the results of that. None of them is worth a name.
return function(out, range)
	local function step(seed)
		seed = seed * 3 % 101
		return seed + 1, seed
	end
	local function half(value)
		value = math.abs(value)
		return value / 2 + value % 7
	end

	local state = 7
	for i = 1, 3 do
		local value
		value, state = step(state)
		out[i] = value
	end
	out.half = half(state + out.offset)

	local list = out.list
	local first = list
	out.pair(first.a, first.b)
	list = out.other
	out.pair(list, list)

	local low, high = range()
	local top = high
	while low < top do
		low, top = range(low, top)
	end
	return low, top
end
