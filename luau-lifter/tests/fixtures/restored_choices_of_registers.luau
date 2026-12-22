-- In the functions `count`, `busy` and `spare` are upvalues, which take a jump
-- to choose. Where the calls stand they are registers: one operation.
local count, spare = 0, tostring(print)
local busy = #spare > 3

local function add(list, text, order)
	count += 1
	local entry = { text = text, order = order or count }
	table.insert(list, entry)
	return entry
end

local function named(name)
	return name or spare
end

local function waits(since)
	return os.clock() - since < 0.25 or busy and spare
end

local list = {}
for index, text in ipairs({ "a", "b" }) do
	add(list, text, index * 2).last = true
end
add(list, "c", nil)
print(named(list[1].text), named(list[9]), list[3].order)

local since = os.clock()
while waits(since) and #list < 9 do
	add(list, "more", #list)
end
return function(name, value)
	-- Upvalues here too.
	return named(name), add(list, value, name)
end
