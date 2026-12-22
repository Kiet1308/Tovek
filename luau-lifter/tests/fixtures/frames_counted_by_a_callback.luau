-- `where` counts frames and is handed out: it may be the callback.
local function where()
	return debug.info(3, "l")
end

local function guarded(callback, value)
	if value == nil then
		print("nothing to do")
		return nil
	end
	return callback(value)
end

return function(callback, first, second)
	local a = guarded(callback, first)
	local b = guarded(callback, second)
	return a, b
end, where
