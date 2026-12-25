--!native
-- Native code records the types of all variables but the parameters.
-- `luau-compile --binary -O2 -g1 -t1`.
local function moved(position: Vector3, by: number, list: { Vector3 })
	position = list[1]
	print(position, position)
	if by > 2 then
		by = by - 2
		print(by, by)
	end
	local other = position
	position = list[2]
	print(other, position, position)
	return position
end
return moved
