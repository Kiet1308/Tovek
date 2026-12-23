-- The variable of the loop and the last value are returned in one register, but
-- they are no value that meets behind the loop.
-- luau-compile --binary -O1 -g0
local function first(list)
	for _, item in list do
		print(item)
		return item
	end
	local a, b, c, d = print()
	return a, print(list)
end
local function counted()
	for i = 1, 2 do
		print(i)
		return i
	end
	local a, b = print()
	return math
end
print(first, counted)
