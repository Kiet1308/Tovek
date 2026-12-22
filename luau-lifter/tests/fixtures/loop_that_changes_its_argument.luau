local record, input = ...
local out = {}
local function put(at, v)
	if v < 0 then v = -v end
	out[at] = tostring(v)
end
local function first(v)
	local n = 0
	while v < 0 and n < 3 do
		n += 1
		put(n, v)
	end
	return v, n
end
record(record(first)(input + 250))
local function second(v)
	local n = 0
	while v < 0 and n < 3 do
		n += 1
		if v < 0 then v = -v end
		out[n] = tostring(v)
	end
	return v, n
end
record(record(second)(input * 100))
