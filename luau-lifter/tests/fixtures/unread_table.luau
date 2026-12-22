local States = { On = "On", Off = "Off" }
local Module = {}

function Module.set(object, on)
	object.state = if on then "On" else "Off"
end

return Module
