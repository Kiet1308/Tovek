-- Luau gives a table the size its stores have in the order of the text. `#` beside
-- the hole at 2 depends on it.
local dropped = {}
local function first(value)
	dropped[1] = value
	dropped[3] = value
end
local function second(ready)
	while true do
		if ready then
			ready = report(ready)
		end
		dropped[2] = ready
	end
	dropped[3] = ready
end

local copied = {}
local function third(value)
	copied[1] = value
	for index = 3, 1, -1 do
		value = index % 1
		total, copied[3] = value * value, value
		index = math.sqrt(2)
		report(index)
	end
end
local function fourth(value)
	copied[2] = value
	copied[3], copied[report(value)] = 1, value
	copied = {}
end

return first, second, third, fourth, dropped, copied
