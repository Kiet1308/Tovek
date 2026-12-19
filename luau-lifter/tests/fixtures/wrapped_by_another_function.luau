local M = {}

-- `wrap` stores into the variable `before` was copied from.
function M.hook(self, resolve)
	local callback = resolve
	local before = callback
	local function wrap()
		callback = function(...)
			return before(...)
		end
	end
	wrap()
	callback(self)
end

-- The copy of a copy.
function M.twice(self, resolve)
	local callback = resolve
	local before = callback
	local first = before
	self.Undo = function()
		return first
	end
	self.Set = function(value)
		callback = value
	end
	return callback
end

return M
