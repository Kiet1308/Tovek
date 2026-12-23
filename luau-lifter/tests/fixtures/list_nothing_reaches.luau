local count = 0
local function double(x)
	count += 1
	return x * 2
end
local function run(a)
	print(double(a), double(a + 1))
	while true do
		a += double(a)
		if a > 100 then
			return a, count
		end
	end
	local list = { a, double(a), print(a) }
	return list
end
print(run(3))
