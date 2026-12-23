local calls = 0
local function mark() calls += 1; return 3 end
local function stamp() print("stamp") end
return function(key, others)
	local function change() key = "after"; return true end
	return {
		[key] = 9,
		later = stamp(),
		if change() then 1 else 2,
		mark(),
		others(),
	}
end
