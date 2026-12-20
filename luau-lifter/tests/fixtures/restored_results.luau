-- Nothing but copies: which of them are whose result is all there is to see.
local function project(x, y, z)
	y = x
	return z, nil, x, y
end
local function read(a, b, c, d)
	local first, hole, third, fourth = project(d, a, c)
	return first, hole, third, fourth
end

-- What `many` gives is read by the code of the argument.
local function show(value)
	print(value)
end
show(math.max(many()))

return { project = project, read = read }
