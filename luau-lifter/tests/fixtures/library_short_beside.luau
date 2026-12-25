--!strict
-- `library_short.luau` and eight functions more.
local Maps = {}

function Maps.keys(map)
	local found = {}
	for key in pairs(map) do
		table.insert(found, key)
	end
	return found
end

function Maps.values(map)
	local found = {}
	for _, value in pairs(map) do
		table.insert(found, value)
	end
	return found
end

function Maps.merge(one, other)
	local both = table.clone(one)
	for key, value in pairs(other) do
		both[key] = value
	end
	return both
end

function Maps.ends(list)
	return list[1], list[#list], #list
end

function Maps.swap(list, left, right)
	list[left], list[right] = list[right], list[left]
end

function Maps.total(list)
	local sum = 0
	for _, amount in ipairs(list) do
		sum += amount
	end
	return sum
end

function Maps.flip(map)
	local turned = {}
	for key, value in pairs(map) do
		turned[value] = key
	end
	return turned
end

function Maps.fill(list, count, value)
	for at = 1, count do
		list[at] = value
	end
end

function Maps.least(list)
	table.sort(list)
	return list[1], #list
end

function Maps.drop(list, unwanted)
	table.remove(list, table.find(list, unwanted))
end

function Maps.nudge(point, step)
	point.X += step.X * 2
	point.Y += step.Y * 2
end

return Maps
