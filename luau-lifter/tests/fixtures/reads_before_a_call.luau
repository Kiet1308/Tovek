local base = 100
local function bump()
	base = 1
	return 42
end
local function chosen(quiet)
	local value
	if quiet then
		value = 0
	else
		value = bump()
	end
	return base + value
end
print(chosen(false))
