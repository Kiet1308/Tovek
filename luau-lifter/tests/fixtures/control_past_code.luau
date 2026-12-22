local up, w = ...

local function find(list, id)
	for _, v in list do
		if v.id == id then
			return v.n
		end
	end
	w(id)
	return id > 5
end

local function found_in_a_loop(list, id)
	local v = find(list, id)
	up(v, id)
end

local function pick(a, b)
	if a then
		local c = up(a)
		if c then
			w(c)
			return c
		end
		w(b)
	end
	up(b)
	return b
end

local function nested(a, b)
	local v = pick(a, b)
	up(v)
end

local function first(list)
	repeat
		for _, item in list do
			if w(item) then
				return item
			end
		end
		w(list)
	until not up()
	w(up)
	return nil
end

local function two_loops(list)
	local v = first(list)
	up(v, list)
end

local function is(a, b)
	if a.x then
		return a.x == b
	elseif a.y then
		w(a)
	end
	return b.y == a
end

local function two_ways_out(a, b)
	if a and is(a, b) then
		w(a)
	else
		up(b)
	end
end

return { found_in_a_loop, nested, two_loops, two_ways_out }
