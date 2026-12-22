for index = 4, 0, -1 do
	local copy, other = index, (first or second)
	if ready then
		return copy, "nil"
	end
end
for index = 4, 0, -1 do
	local copy, other = index, not not (extra and first or second == "Name")
	if ready then
		return copy, "nil"
	end
end
