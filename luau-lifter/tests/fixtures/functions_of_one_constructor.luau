local log, state = ...
local function clean(quiet)
	state.active = false
	log("finished", quiet)
end
local Events = {
	finish = function(_, again)
		clean(true)
		if again then
			log("again")
		end
	end,
	setup = function(_, name)
		clean(true)
		state.name = name
	end,
}
return Events
