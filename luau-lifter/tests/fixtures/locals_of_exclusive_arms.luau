-- Each arm has a local of its own, all in one register.
local function ladder(kind, value)
	if kind == 0 then
		local first = value + 1
		if first > 3 then first = 3 end
		return first
	end
	if kind == 1 then
		local second = value * 2
		while second > 10 do second -= 3 end
		return second
	end
	local third = value - 1
	if third < 0 then third = -third end
	return third
end

-- Nobody stores nil for one `return` of all arms.
local function lookup(kind, value)
	if kind == 1 then
		local found = report("one", value)
		return found
	end
	if kind == 2 then
		local found = report("two", value)
		return found
	end
	return nil
end

-- One variable, declared above the arms.
local function shared(kind, value)
	local result = 0
	if kind == 1 then
		result = value * 2
		while result > 10 do result -= 3 end
	elseif kind == 2 then
		result = value + 1
	end
	return result
end

local function swapped(a, b, c)
	a, b = b, a
	report(a, b)
	a, b, c = c, a, b
	return a - b, a, c
end

local function gcd(a, b)
	while a > 20 do
		a, b = b, a
		a += b
		report(a, b)
	end
	return b
end

return ladder, lookup, shared, swapped, gcd
