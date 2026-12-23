local limit = ...
local function first(shared)
	Run(function()
		shared += 1
	end)
	Say(One(Two(Three(Four(Five(Six(Seven(Eight(Nine(shared))))))))))
end
local function second()
	Say(1)
	Say(2)
	Say(3)
	if ready then
		local unused = (if true then true else false) and 7 ~= limit
	end
end
