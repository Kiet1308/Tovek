local function skip(first, second)
end
print({ [vector.create(1, 2, 3)] = value, skip(value, true, Next(2)), b = Next(1) })
print({ [0 / 0] = 1, (function() local s = Next(1) s += s return s end)() })
local function either(a, b)
	return a or b, a and b
end
if either(Next(1), { 1, 2, 3 }) then
	print(either(1, 2))
end
