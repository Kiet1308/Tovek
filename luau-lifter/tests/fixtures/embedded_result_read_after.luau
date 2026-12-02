local log = {}
local function note(...) log[#log + 1] = select("#", ...) return ... end
local state = 0
local function h0(p0, p1, p2)
	note(p0, p1, p2)
	return p2, state
end
local function h2(p0)
	if (tonumber(p0) or 0) + 8 then note("then", (tonumber(p0) or 0) + 8) else note("else") end
	if type(p0) == "function" then note("fn", p0()) end
	state = state + 1
	return p0
end
local function main2(x, y)
	local v0 = h2(-3)
	note(v0)
	y = h0(x, 1, v0)
	return x, y
end
print(pcall(main2, 1, 2))
print(h2(1), h0(1))
