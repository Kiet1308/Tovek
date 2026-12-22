-- With -g2 the parameter and the first local of a copy have names of their own.
local function shout(text)
	return text .. "!"
end

local function pick(value, other)
	local best = value
	if best < 0 then
		best = other
	end
	return best
end

local function total(from, count)
	local sum = from
	for i = 1, count do
		sum += i
	end
	return sum
end

return function(person, first, second)
	local greeting = shout(person.name)
	local chosen = pick(first, second)
	local all = total(second, first)
	-- Its own variable, which goes on.
	local kept = person.name
	print(shout(kept), kept)
	return greeting, chosen, all
end
