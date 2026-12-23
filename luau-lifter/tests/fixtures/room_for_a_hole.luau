local function collect(a, b, c)
	local list = {}
	if a then list[1] = a end
	if b then list[2] = b end
	print(c)
	list[3] = c
	return list
end
print(#collect(1, nil, 3))
print(#collect(1, 2, 3))
