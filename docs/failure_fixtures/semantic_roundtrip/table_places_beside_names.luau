-- Luau gives `{}` the places of a list for every item it sees stored further
-- down. `{ x = pick(nil) }` with those stores behind it has none, so `#` found
-- another end beside a hole.
local function pick(value)
	return value
end
local pickers = { pick }

local function reread(first, second)
	local t = {}
	t.x = pickers[1](first)
	local item = t.x
	t[1] = item
	t[2] = pickers[1](second)
	return t
end
print(#reread(nil, 3), #reread(1, 3), #reread(1, nil))

local function looped(first, last)
	local t = {}
	t.name = pickers[1]("name")
	for i = 1, 4 do
		t[i] = if i == first then nil else i * last
	end
	return t
end
print(#looped(2, 3), #looped(1, 5), #looped(4, 1))

local function keyed(key, value)
	local t = {}
	t.a = pickers[1](1)
	t.b = pickers[1](2)
	t.c = pickers[1](3)
	t.d = pickers[1](4)
	t.e = pickers[1](5)
	t[1] = pickers[1](value)
	t[2] = pickers[1](7)
	t[key] = pickers[1](6)
	return t
end
print(#keyed("key", nil), #keyed("key", 1), #keyed(3, 1))

-- A constructor of the two items has no place for the name.
local function again(first, second)
	local t = {}
	t[1] = pickers[1](first)
	t[2] = pickers[1](second)
	t[2] = pickers[1](second)
	local item = t.x
	t.y = item or second
	return t
end
print(#again(nil, 3), #again(1, 3))

-- What both arms end with is written once behind them. In that order Luau
-- finds a place for one item only.
local function merged(first, second)
	local t = {}
	if first then
		t[1] = first
	else
		t[2] = second
		t[1] = first
	end
	t.name = pickers[1]("name")
	return t
end
print(#merged(nil, 3), #merged(1, 3))

-- Every item is in the constructor, which then has places for them.
local function listed(value)
	return { x = pickers[1](1), [1] = pickers[1](value), [2] = pickers[1](2) }
end
print(#listed(nil), #listed(1))
