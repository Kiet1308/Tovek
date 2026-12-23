-- `luau-compile` 0.751, -O1 -g1: every local below ends with its last reader,
-- and the next one gets its register.
local Package = script.Parent.Parent
local Signal = require(Package.Signal)
local Spring = require(Package.Spring)

local Meter = {}
Meter.__index = Meter

function Meter.sweep(self, points)
	local width = math.floor(self.limit * self.step)
	print(width, width / 2)
	local seen = {}
	for index, point in points do
		seen[point.name] = index
	end
	return seen
end

function Meter.watch(self, part)
	local changed = part:GetPropertyChangedSignal("Size")
	changed:Connect(print)
	self.changed = changed
	local spring = Spring.new(part.Size)
	spring:start()
	self.spring = spring
	local function stop()
		spring:stop()
	end
	self.stop = stop
	Signal.new(stop):connect(stop)
end

return Meter
