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
			return item
		end
	until w()
	return list
end

local function out_of_two_loops(list)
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

local function step(a, b)
	if a then
		if up(b) then
			w(a)
			return
		end
		w(b)
	end
	up(b)
end

local function to_the_end_of_a_repeat(a, b)
	repeat
		step(a, b)
		w(a, b)
	until up(a)
end

local function name_of(v)
	return v.n
end

local function call_in_a_choice(a, b)
	local name = a and name_of(a) or b
	up(name, name)
end

return { to_the_end_of_a_repeat, call_in_a_choice, found_in_a_loop, nested, out_of_two_loops, two_ways_out }
