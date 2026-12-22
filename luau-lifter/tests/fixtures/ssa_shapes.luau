local limit = 3
local count = 0

local function step(x)
	count += 1
	return x and x.next
end

-- The exit of the inner loop is the end of an arm, so its jumps were sent on.
local function inner_exit(list, other, wide)
	while list.open do
		if wide then
			for _, item in other do
				if item == list then
					break
				end
				step(item)
			end
		else
			step(list)
		end
	end
end

-- No arm says `return`, but the code of each ends with one.
local function folded(self, n)
	if n == 1 then
		if self.ready then
			self.x = 1
		end
	elseif n == 2 then
		self.x = 2
	else
		self.y = 3
	end
end

local function written(self, n)
	if n == 1 then
		self.x = 1
		return
	end
	if n == 2 then
		self.x = 2
		return
	end
	self.y = 3
end

local function found(list, id)
	local result
	for _, item in list do
		if item.id == id then
			result = item
			break
		end
		step(item)
	end
	return result
end

local function chosen(t, key)
	if t.whole then
		return t.x
	end
	local value = t[key]
	step(value)
	if value then
		step(t)
	end
	return value
end

local function operands(a, b)
	return a and "text" or b.name
end

-- A loop at the first word.
local function spin(x)
	while x do
		x = step(x)
	end
	return x
end

local function numbers(list)
	local sum = 0
	local text = 0
	for i, item in list do
		item = item + i
		sum += 1
		text = text .. "x"
		step(item)
	end
	return sum, text
end

-- Both loops begin at one word.
local function chains(list)
	for _, item in list do
		while item do
			item = item.next
		end
		step(list)
	end
end

local lib = math
local function library(a, b, ...)
	local top = lib.max(a, b.x, 5)
	return top, lib.floor(a), select(2, ...), math.min(step(b))
end

local function plain(list)
	for key, value in step(list), nil, nil do
		print(key, value)
	end
	for key, value in step(list) do
		print(key .. value, limit)
	end
end

shared.shapes = {
	inner_exit = inner_exit, folded = folded, written = written, found = found, chosen = chosen,
	operands = operands, spin = spin, numbers = numbers, chains = chains, library = library, plain = plain,
	reset = function()
		count = 0
		return step
	end,
	resetter = function()
		return function()
			count = 0
		end
	end,
}
