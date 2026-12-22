local first, second = a, b
if ready then
	first, second = second, first
end
report(first, second)
while more() do
	first, second = second, first
	report(first)
end
local function swap(left, right)
	left, right = right, left
	return left, right
end
report(first, second, swap)

local one, two, three = a, b, c
local count = -127
if quiet then
	while test(count) do
	end
end
if ready then
	local list = { 1 }
elseif more then
	three, one = one, three
	for key, item in { count * 0.3 } do
		for index = 1, 3 do
			callbacks[index] = function()
				count += step
			end
			count -= 1
		end
	end
end
report(count, three, two, one)
