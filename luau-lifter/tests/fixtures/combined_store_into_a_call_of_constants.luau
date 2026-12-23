local function text(value)
	return tostring(value)
end
local function set(object, key)
	object[key] = 1
end
function run()
	print(1 == set(tostring(1), 1))
end
