-- How values, stores and tables are written. Compiled with
-- `luau-compile --binary -O1 -g1`.
local list, index, first, second = ...

function reversed(a, b)
	if f() > g() then a() end
	if 5 < b then b() end
	return a() >= b.c
end

function updates(object)
	index += 1
	index = 2 - index
	object.count = object.count + 1
	object.count = object.count + bump(object)
	list.total = list.total + bump()
	total = total .. "a" .. index
	object[first] = object[first] * 2
	object[first] = object[second] * 2
	list[first()] -= 1
end

function results(value)
	local a
	value, a = value:pair()
	local b, _, c = value()
	return a, b, c, value
end

function records()
	return { name = "a", first = f(), size = 3, second = g(), last = nil }
end

function twice()
	return { x = f(), x = g(), y = h() }
end

function lists(...)
	local a = { 1, nil, 3, f(), (g()) }
	local b = { [1] = 1, "x", f(), ... }
	return { a, b, n = 2, (...) }
end

function sizes(value, flag)
	local fresh = ({})
	fresh.a = 1
	fresh.b = 2
	local one = ({})
	one.a = 1
	local listed = ({})
	listed[1] = value
	local class = (setmetatable({}, value))
	class.a = 1
	class.b = 2
	return fresh, one, listed, class, { ["a"] = value.a, b = 1 }, { ["a"] = 1, b = 2, ["c"] = #value }
end

function powers()
	local base = first
	base = 2.5
	print(base)
	base = (-(base / 3.141592653589793)) ^ 3
	return base, first ^ 3, 0.1 ^ 2
end

function ends(value)
	if value then
		value()
		return
	end
	list()
end
