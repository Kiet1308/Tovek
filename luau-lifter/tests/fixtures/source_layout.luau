local Signal = require(script.Signal)
local rows = {
	1, 2, 3,
	4, 5, 6,

	7, 8, 9,
}

local settings = {
	Speed = workspace.Speed,
	Name = "run",

	Limits = { workspace.Low, workspace.High },
}
local function clamp(value, low, high)
	if value == nil then return low end
	print(high)
	return value
end

for index, row in rows do
	print(index, row)
end
Signal.connect(
	settings.Name,
	clamp(settings.Speed, rows[1] + 1, rows[2])
)
Signal.connect("stop", function() return settings end)

Signal.new(settings)
	:andThen(function(result)
		print(result)
	end)
	:catch(warn)
return settings
