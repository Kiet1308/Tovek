local trace = {}
local function mark(label, value)
	table.insert(trace, label)
	return value
end

local function bindk(p)
	return function()
		return p
	end
end

-- The constructor goes on after its first item's copy.
local result = {
	mark("first", 1),
	Header = mark("header", 2),
	select(1, "a", "b"),
}

-- One copy of the literal fills the cache the others are compared with.
local seen = {}
for i = 1, 2 do
	local function h()
		return 7
	end
	seen[i] = bindk(h)
	seen[i + 2] = bindk(h)
end
local again = {}
local j = 0
repeat
	j += 1
	local function h()
		return 8
	end
	again[j] = bindk(h)
until j >= 2

-- The shadowing function captures the loop's variable.
for index = 1, 3 do
	while true do
		local tostring = function()
			return "shadow:" .. index
		end
		mark(tostring(), index)
		break
	end
end
print(result, seen[2]()(), again[1] == again[2])
