local function first(list)
	repeat
		for _, item in list do
			return item
		end
	until not waiting()
end

local function report(list, spawn)
	local found = if spawn and first(list) then true else false
	spawn(function()
		print("found", found)
	end)
end

local function choose(list, wanted)
	if wanted and first(list) then
		print("some")
	else
		print("none")
	end
end

return { first, report, choose }
