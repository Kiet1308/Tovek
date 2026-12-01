-- Helpers that return out of a loop, inlined where their result meets other
-- paths.
local function first(list)
	for _, item in list do
		return item
	end
end

local function indexAfter(list, after)
	for i = after or 1, #list do
		return i
	end
end

local function either(frame)
	local body = first(frame.a) or first(frame.b) or first(frame.c)
	print("either", body)
end

local function each(frames, spawn)
	for _, frame in frames do
		local px = first(frame)
		spawn(function()
			print("each", px)
		end)
	end
	for _, frame in frames do
		local body = first(frame.x or {}) or first(frame)
		print("two", body)
	end
end

local function until_(read)
	while true do
		local list, label = read()
		if not list then
			break
		end
		local item = first(list)
		print("until", label, item)
	end
end

local function walk(list)
	local last
	while true do
		last = indexAfter(list, last and last + 1)
		print("walk", last)
		if not last then
			break
		end
	end
end

local function drop(groups)
	local function dropFirst()
		for _, group in groups do
			if group.open then
				for i, item in group do
					if item == 3 then
						print("drop", i)
						return
					end
				end
			end
		end
	end
	dropFirst()
	print("dropped")
end

either({ a = {}, b = { 2 }, c = { 3 } })
either({ a = {}, b = {}, c = {} })
each({ { 4 }, { 5 }, {} }, function(f) f() end)
local reads = { { 6 }, {} }
until_(function() return table.remove(reads), "label" end)
walk({ 7, 8 })
drop({ { open = false, 3 }, { open = true, 1 }, { open = true, 2, 3 }, { open = true, 3 } })
drop({})
