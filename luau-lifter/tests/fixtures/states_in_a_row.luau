-- Machines whose state only says which arm comes next.
local function loop(count)
	local state, i, sum = 1, 0, 0
	while state ~= 0 do
		if state == 1 then
			i = 1
			state = 2
		elseif state == 2 then
			state = if i <= count then 3 else 5
		elseif state == 3 then
			sum += i
			state = 4
		elseif state == 4 then
			i += 1
			state = 2
		elseif state == 5 then
			report("done", sum)
			state = 0
		elseif state == 6 then
			report("junk")
			state = 2
		end
	end
	return sum
end

local function halves(value, list)
	local state = 41
	while true do
		if state < 30 then
			if state < 12 then
				report("end", value)
				break
			else
				value += #list
				state = 7
			end
		else
			if state < 40 then
				report("skip")
				state = 7
			elseif value > 3 then
				report("large")
				state = 35
			else
				report("tiny")
				state = 13
			end
		end
	end
	return value
end

-- No arm leaves the state as it was.
local function chosen(value)
	local state = 41
	while true do
		if state < 30 then
			if state < 12 then
				report("last", value)
				break
			else
				report("small")
				state = 7
			end
		elseif value > 3 then
			report("big")
			state = 7
		else
			state = 13
		end
	end
	return value
end

local function worked(value)
	local state = 5
	repeat
		if state == 5 then
			report("one")
			state = state * 2 + 1
		elseif state == 11 then
			report("two", value)
			state = state - 4
		elseif state == 7 then
			value -= 1
			state = if value > 0 then 11 else 0
		end
	until state == 0
	return value
end

-- One loop goes on in the other, or leaves both.
local function leaves(a, b)
	local state, i, j = 1, 0, 0
	while state ~= 0 do
		if state == 1 then
			state = if i < a then 2 else 7
		elseif state == 2 then
			i += 1
			j = 0
			state = 3
		elseif state == 3 then
			state = if j < b then 4 else 6
		elseif state == 4 then
			j += 1
			state = if i * j == 6 then 5 else 3
		elseif state == 5 then
			report("six", i, j)
			state = 0
		elseif state == 6 then
			report("turn", i)
			state = if i == b then 0 else 1
		elseif state == 7 then
			return "none"
		end
	end
	return i
end

-- Two ways lead to the last arm, one of them out of the loop.
local function shares(a, b)
	local state = 1
	while state ~= 0 do
		if state == 1 then
			state = if a > 3 then 2 else 3
		elseif state == 2 then
			report("large")
			state = 5
		elseif state == 3 then
			state = if a < 0 then 4 else 6
		elseif state == 4 then
			report("below")
			state = 5
		elseif state == 5 then
			report("either", b)
			state = 0
		elseif state == 6 then
			a -= 1
			state = if a == b then 7 else 3
		elseif state == 7 then
			report("equal")
			state = 0
		end
	end
	return a
end

-- Each of these states says something, or the arms are not all there is.
local function named(value)
	local state = "start"
	while state ~= "stop" do
		if state == "start" then
			report("begin")
			state = "work"
		elseif state == "work" then
			value -= 1
			if value <= 0 then
				state = "stop"
			end
		end
	end
end

local function words(text)
	local state, count = 0, 0
	for i = 1, #text do
		local char = string.sub(text, i, i)
		if state == 0 then
			if char ~= " " then
				count += 1
				state = 1
			end
		elseif state == 1 then
			if char == " " then
				state = 0
			end
		end
	end
	return count
end

return loop, halves, chosen, worked, leaves, shares, named, words
