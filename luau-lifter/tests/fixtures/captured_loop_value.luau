-- A captured variable takes the loop's own value on one path.
local function collect(items, record)
	for key, child in items do
		local value
		if type(child) == "number" then
			value = child
		else
			value = child.x
		end
		record[key] = function()
			return value
		end
	end
	return record
end

for _, read in collect({ 1, { x = 2 }, 3 }, {}) do
	print(read())
end
