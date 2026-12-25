--!strict
-- Three helpers of a few lines, which many scripts have in the same words.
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

return Maps
