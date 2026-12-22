local Players = game:GetService("Players")
local RunService = game:GetService("RunService")
local Signal = require(script.Signal)
local reads = {}
reads.count = 0

function reads.escape(text)
	text = string.gsub(text, "&", "&amp;")
	text = string.gsub(text, "<", "&lt;")
	return text
end

function reads.merge(from: any, to: any)
	if type(from) == "table" then
		local first, second = from, to
		first.size = second.size
		first.name = second.name
		return first
	end
	return to
end

function reads.sum(a, b)
	local total = a.value + b.value
	return total
end

function reads.found(object, name)
	local child = object:Find(name)
	return child
end

function reads.bound(input)
	if (reads.keys[input] or false) then
		reads.count += 1
	end
	while (Players.busy or nil) do
		reads.wait()
	end
end

function reads.mixed(seed)
	seed = bit32.bxor(seed, bit32.lshift(seed, 13))
	local list = {}
	for i = 1, 4 do
		list[i] = seed + i
	end
	local first = list[1]
	if first > 3 then
		RunService.Stepped:Connect(function(...)
			reads.count = select("#", ...)
			Signal.fire(...)
		end)
	end
	return list
end

function reads.clamped(value)
	value = if value < 0 then 0 elseif value > 100000000000000000 then 100000000000000000 elseif value ~= value then 1 else value
	reads.last = value
	return value
end

local clock = require(script.Clock).new()
local limits = { [1] = 0.5, [2] = 1, [3] = 2 }
local old, new = {}, {}

function reads.swap()
	old, new = new, old
	return limits[clock:step(old, new)]
end

function reads.clean(item)
	local text = item.raw
	text = string.upper(text)
	text = string.reverse(text)
	reads.last = { text, limits }
end

function reads.entry(name, size)
	local entry = {}
	entry.name = name
	entry.size = size
	return entry
end

function reads.near(a, b)
	return (a.position.unit * a.direction.unit * a.size.unit * b.position.unit * b.direction.unit * b.size.unit).magnitude
end

return reads
