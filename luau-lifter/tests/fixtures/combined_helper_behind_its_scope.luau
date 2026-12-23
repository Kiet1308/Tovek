if ready then
	local function once(value)
		total = limit + value
	end
	keep(once)
elseif true then
	return
end
function add(value)
	total = limit + value
end
