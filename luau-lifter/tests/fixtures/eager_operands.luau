local M = {}

-- Both sides are locals: `Access` runs whatever `on` is.
function M.negated(self)
	local on = self.Logic:Emoting() or self.Until
	local free = not self.Camera:Access(true)
	return on and free
end

function M.called(self)
	local on = self.Logic:Emoting()
	local free = self.Camera:Access(true)
	return on or free
end

-- Nothing can tell when a table was made.
function M.made(self)
	local on = self.On
	local none = {}
	return on or none
end

return M
