local M = {}
function M.first(list)
	for _, value in list do
		local function keep() return value end
		value = value:await()
		return value
	end
end
function M.found(list)
	for _, value in list do
		local function keep() return value end
		value = 1
		if value then return value end
	end
end
return M
