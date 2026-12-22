local Door = require(script.Door)

return {
	LIMIT = 3,
	open = function(door)
		door.shown = true
		return Door.open(door)
	end,
	close = function(door)
		door.shown = false
		return Door.close(door)
	end,
}
