local tail, size = ...
local first = { 1, [1] = 10, { 5 }, tail(0, 1) }
local named = { size(), k = 1, [""] = tostring(size), [1] = 10, tail(0.5) }
local later = { 1, 2, [10] = 5, 3, tail() }
print(first, named, later)
local function choose(way)
	local list
	if way == 1 then
		list = { [1] = size(), { 3, "x" }, [2] = 1, tail(1), tail(2) }
	elseif way == 2 then
		list = { tail(1) + 1, { 0 }, [1] = size(), tail(2) }
	end
	print(list)
	return list
end
return choose
