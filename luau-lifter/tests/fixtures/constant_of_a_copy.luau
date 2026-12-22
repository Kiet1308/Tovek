local out = {}
local function put(v)
	if v < 0 then v = -v end
	return "<" .. tostring(v) .. ">"
end
local function once(v, go)
	local s = "-"
	if go then
		local s = put(v)
		out[9] = s
	end
	return v, s
end
local function each(v, count)
	local s = "-"
	for i = 1, count do
		local s = put(v)
		out[i] = s
	end
	return v, s
end
return once, each
