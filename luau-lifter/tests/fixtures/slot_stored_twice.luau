local function twice(give)
	local list = {}
	list[1] = nil
	list[1] = nil
	list.kind = give(3)
	give(list)
end

local function beside(give, key)
	local list = {}
	list[1] = give(1)
	list[2] = give(2)
	list[key] = give(3)
	list.kind = give(4)
	give(list)
end

return { twice = twice, beside = beside }
