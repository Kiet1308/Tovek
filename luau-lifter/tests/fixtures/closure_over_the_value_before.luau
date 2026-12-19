-- Each function made here calls the one the variable held before it.
local module = {}

function module.finally(self, resolve, handler, onlyOk)
	local callback = resolve
	if handler then
		callback = handler(resolve)
	end
	if onlyOk then
		local before = callback
		callback = function(...)
			if self.rejected then
				return resolve(self)
			end
			return before(...)
		end
	end
	table.insert(self.queue, callback)
	callback(self)
end

function module.counter(limit)
	local function count(n)
		if n >= limit then
			return n
		end
		return count(n + 1)
	end
	return count(0)
end

return module
