local state = 0
local function bump(...) state = state + 1 return "bump", state end
local function h2(p0, p1, p2)
	print("CASE\t" .. tostring((p2 or -3)))
	return `a{p1}: {p1}`
end
local function main0(x, y)
	y = h2("", bump(), nil)
	return x, y
end
print(main0(1, 2))
print(h2(1, 2, 3))
