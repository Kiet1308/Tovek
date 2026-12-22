local function pick(g, k, m, n, h)
	return g and (if k then m else n) or h
end
local function label(count, plural, single, none)
	print("items:", count and (if count > 1 then plural else single) or none)
end
print(pick(1, 2, 3, 4, 5), label(2, "many", "one", "none"))
