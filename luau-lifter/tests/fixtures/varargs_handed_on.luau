local M = {}

local function make(name)
	if type(name) ~= "string" then
		error("must be a string", 2)
	end
	return function(options)
		return Instance.new(name), options
	end
end

function M.only(...)
	return make(...)
end

function M.after(...)
	print("made")
	return make(...)
end

-- The first value is read again.
function M.both(...)
	local name = ...
	return make(name), name
end

return M
