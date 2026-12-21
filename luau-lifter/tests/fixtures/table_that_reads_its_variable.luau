local function choose(way)
	local list
	if way == 1 then
	elseif way == 2 then
		list = { (list and tail(1) ~= nil and true) + 1, { 0 }, [1] = size(), tail(2) }
	end
	return list
end
return choose
