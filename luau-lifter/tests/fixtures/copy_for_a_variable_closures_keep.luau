local function first(x)
	if a then
		return nil, b, f()
	end
end

local function both(x)
	return first(1), a
end

local kept = c
for i = 1, n do
	g[i] = function()
		return kept
	end
end
kept = both()
