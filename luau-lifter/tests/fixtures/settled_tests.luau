-- Tests whose answer the code gives itself.
local DEBUG = false
local LEVEL = 3

local function log(text)
	if DEBUG then
		report("[debug]", text)
	end
	if LEVEL > 5 then
		warn("loud", text)
	elseif LEVEL == 3 then
		report("info", text)
	end
	return text
end

local function constants(value, other)
	if value and false then
		report("both")
	end
	for i = 1, 0 do
		report(i)
	end
	while 1 > 2 do
		report("greater")
	end
	repeat
		report("once")
	until true
	return if value then 1 else 2, other and "yes" or "no"
end

local function again(value, other)
	if value then
		if value then
			report("one")
		else
			other.never()
		end
	end
	if other == 1 then
		report("two")
	elseif other == 1 then
		other:never()
	end
	-- This says nothing new, and nothing goes with it.
	if not value then
		return "none"
	end
	while value do
		other -= 1
		if other < 0 then
			break
		end
	end
	return value and other
end

local function flags(a, b)
	local done = false
	local result
	repeat
		if not a then
			result = "none"
			done = true
			break
		end
		if b then
			result = "both"
			done = true
			break
		end
		result = "one"
		done = true
	until done
	if done then
		return result
	end
	return "never"
end

return log, constants, again, flags
