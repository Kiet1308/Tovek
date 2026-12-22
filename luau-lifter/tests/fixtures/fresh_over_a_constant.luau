local made = {}
for i = 1, 2 do
	local TRIES = 3
	made[i] = function()
		return TRIES
	end
end
do
	local ONCE = 4
	made[3] = function()
		return ONCE
	end
end
return made[1] == made[2]
