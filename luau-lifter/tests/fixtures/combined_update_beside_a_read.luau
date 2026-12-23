local function run(value, other)
	local function unused()
		local rest, last = value % value, other
	end
	local count = 0
	repeat
		count += 1
		value = value % value
	until count >= 2
	return other, value
end
print(run(3, 4))
