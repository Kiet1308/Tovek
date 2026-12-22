-- `warnOf` counts frames, and is handed out: it may be any callback. But the
-- library runs none in `last`.
local function last(path: string)
	local name = string.match(path, "%.%u[%w]-$")
	if name then
		return string.gsub(name, "^%.", "")
	end
	return path
end

local function edited(path: string, edit)
	local name = string.match(path, "%.%u[%w]-$")
	if name then
		return string.gsub(name, "^%.", edit)
	end
	return path
end

local function warnOf(kind)
	local path, line = debug.info(3, "sl")
	print("old", kind, last(path), line)
	print("old", kind, edited(path, kind), line)
end

return warnOf
