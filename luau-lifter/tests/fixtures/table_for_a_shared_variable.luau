local function choose(way)
	local list
	if way == 1 then
		list = { [1] = (list and size() == true), { 3, "x" }, [2] = 1, tail(1), tail(2) }
	elseif way == 2 then
		game.Changed:Connect(function()
			list = { tail(1) + 1, { 0 }, [1] = size(), tail(2) }
		end)
	end
	return list
end
return choose
