local DEBUG = false
local config = require(script.Config)
local count = 0

local function step()
	count += 1
	return count
end

if DEBUG then
	local function report(kind)
		print(kind, config.name, count)
		count = 0
	end
	report("start")
	script.Changed:Connect(function(property)
		report(property)
		config.changed(property)
	end)
end

-- Luau copies this one here and makes no closure of it.
local title = (function()
	if config.short then
		return config.name:sub(1, 8)
	end
	return config.name
end)()

return { step = step, title = title }
