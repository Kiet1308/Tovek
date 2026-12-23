-- A loop that has a first turn and no second one: the test and the jump back go.
local function first(list, other)
	local count = 0
	while count < 2 do
		count += 1
		if other then
			report(count, other)
		end
		return list[count]
	end
end

-- Every way through the body leaves.
local function pick(value)
	local count = 0
	while count < 2 do
		count += 1
		value = (if ready then 1 elseif ready then other else 1)
		return value
	end
end

-- One without an end keeps its place where the code behind it goes.
local function forever(list)
	local ready = true
	while ready do
		report("again", list)
	end
	report("never")
end

return first, forever, pick
