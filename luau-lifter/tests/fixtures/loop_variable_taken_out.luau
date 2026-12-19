-- The variable of a `for` and one outside it swap what they hold.
local function swap(frames, spawn)
	for _, frame in frames do
		frames, frame = frame, frames
	end
end

-- `first` gives an item out of two loops, once inlined.
local function first(list)
	repeat
		for _, item in list do
			return item
		end
	until not OFF
end

local function each(frames, spawn)
	for _, frame in frames do
		local found = first(frame)
		spawn(function()
			print("each", found)
		end)
	end
end

return { swap, each }
