-- Steps that have a variable in the source, and what reads better in place.
-- `luau-compile --binary -O2 -g1` and `-g0`.
local function sums(make, box, list, at)
	-- Two operations are a step, one is none.
	for i = 1, 10 do
		local x = i * 0.65 + 15
		local far = i * 2
		local brick = make(box(0.3, 0.2), x, far)
		list[i] = brick
	end
	-- An item of a table is one.
	local own = list[at]
	make(own, 4)
end

local function tables(make, walk)
	-- An argument is not stored under a name, a field is.
	local names = { "one", "two", "three", "four", "five", "six" }
	for _, name in walk, names do
		make(name)
	end
	local size = { x = 1, y = 2 }
	make.size = size
end

local function updates(data, list)
	-- What is made of a variable in its own register is stored there.
	local label = data.label
	if data.short then
		label = label:sub(1, 8)
	end
	label = label or "none"
	print("label", (tostring(label)))
	-- A constant is where several steps start.
	local total = 1203
	total *= data.scale
	total += data.extra
	local once = 1203
	once *= data.scale
	print(total - once, total, once)
	for _, item in list do
		item = data[item]
		print(item, item)
	end
end

local function declared(data, limit)
	-- In the order of the registers.
	local wide, high
	local size = data.size * limit
	if size > 4 then
		high = 2
		wide = size
	else
		wide = 1
		high = size
	end
	return wide, high, size
end

local function unread(value)
	-- Nothing but the result tells of this call.
	local text = tostring(value)
	return value
end

local function entries(list, number)
	local function push(kind, value)
		table.insert(list, number(kind))
		table.insert(list, value)
	end
	local last = number(5)
	-- The registers of a call put back say nothing of the one before it.
	push(14, number(1000))
	push(15, last)
	return last
end

local function locked(self, key, later)
	-- Closures share it, and it is updated before they are made.
	local id = self.locks[key] or 0
	id += 1
	self.locks[key] = id
	later(function()
		id -= 1
		return id
	end)
end

local function told(message, data)
	-- On a line below the call it is another statement.
	if type(message) == "function" then
		local text, more = message()
		message = text
		if more ~= nil then
			data = more
		end
	end
	print(message, data, data)
end

local function walked(node, kinds, change)
	-- An operand may stand on a line above the rest of its condition.
	if
		bit32.band(node.flags, change)
		~= kinds.None
	then
		node.first(kinds)
	end
	local kind = bit32.band(node.flags, 4)
	if kind ~= kinds.None then
		node.first(kinds)
	end
end

local function moved(from, to, list, i, later)
	-- Several on one line: short ones stay together, calls have a line of their own.
	local x, y, z = from.X, from.Y, from.Z
	local dx, dy = to.X - from.X, to.Y - from.Y
	local near, far = list[i], list[i + 1]
	local total, count = 0, 0
	local left, right = later(i - 1), later(i)
	-- Two statements on a line: the second one needs the first, or what the first one
	-- needs is in the register the second one would have.
	local wide = from.Wide local high = wide + 2
	local over = to.Y * from.Y local below = to.Z
	local best, most = nil, 7
	local open, shut = from.Open, from.Shut
	later(function()
		open, shut = shut, open
	end)
	for _, item in list do
		total += item
		count += 1
		if item > most then
			best, most = item, item
		end
	end
	local absolutePosition, absoluteRotation, absoluteSize = from.AbsolutePosition, from.AbsoluteRotation, from.AbsoluteSize
	later(absolutePosition, absoluteRotation, absoluteSize, absoluteSize)
	return x, y, z, dx * dy, near, far, total, count, left, right, wide, high, open, shut, over, below, best
end

local function asked(self, key)
	-- A test that chooses nothing is not written, nor is the variable for it.
	local done = self.run(key)
	if done then
	end
	-- Nothing else tells of this call, and to compare two values may do something.
	local text = tostring(key)
	if text then
	end
	local wide = self.run(key, 2)
	if wide > self.limit then
	end
	return key
end

local function scaled(quest, cell, find)
	-- What a variable is on its way is not what it is for.
	local share = quest.done / quest.all
	share = math.clamp(share, 0, 1)
	cell.Size = UDim2.new(share, 0, 1, 0)
	-- What is worked out from a result is one, and zero is no product.
	local best = find(quest)
	best = math.min(best, 10)
	local far = 0
	if quest.wide then
		far = quest.wide * cell.wide
	end
	return best, best, far, far
end

local function filled(old, new, inside, lanes)
	if old == nil then
		new.child = lanes(new, nil, inside)
	else
		new.child = lanes(new, old.child, inside)
	end
end

local function waiting(old, new, lanes)
	-- What is part of a call put back has no line of its own.
	local children = new.waiting.children
	filled(old, new, children, lanes)
	return new.child
end

local function checked(expect, value, run)
	-- A field behind a call that goes on for some lines stands on the last of them.
	expect(
		run(value, 5)
	).never.fails()
	run(function()
		value.done = run
	end).ended = value
	-- One of a variable is another statement.
	local made = expect(
		run(value, 6)
	)
	made.never.fails()
end

return { sums, tables, updates, declared, unread, entries, locked, told, walked, moved, asked, scaled, waiting, checked }
