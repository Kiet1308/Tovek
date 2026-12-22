--!native
local function scopes(a, ...)
	local total = 0
	for index, value in a.list do
		local same = value
		local part = same.size.x * index
		total += part
	end
	print(total)
	local first = a and a.first or total
	local copy = first
	if first == nil then
		local first = ...
		print(first)
	end
	local picked = if total > 3 then "many" else "few"
	return copy, picked
end

local function counted(n)
	for i = 1, n do
		i += 1
		print(i)
	end
end

return { scopes = scopes, counted = counted }
