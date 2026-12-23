-- What `==` tells of functions: a new one each time where a variable changed,
-- one object where Luau wrote out the loop around it.
-- luau-compile --binary -O2 -g1
local options = { false, "no" }
local choice
if tonumber("1") == 1 then
	choice = options[1]
else
	choice = options[2]
end
local function fresh(...)
	return function()
		return choice
	end
end
print(fresh() == fresh())

local fixed = tostring(17)
local function shared(...)
	return function()
		return fixed
	end
end
print(shared() == shared())

local function written(...)
	local made = {}
	for i = 1, 2 do
		made[i] = function()
			return 7
		end
	end
	return made
end
local made = written()
print(made[1] == made[2], made[2]())
