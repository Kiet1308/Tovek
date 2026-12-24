local Turret = {}
Turret.__index = Turret

function Turret.new(model, range)
	local self = setmetatable({}, Turret)
	self.model = model
	self.range = range
	self.heat = 0
	return self
end

function Turret:AimAt(point, dt)
	self.model:PivotTo(CFrame.lookAt(self.model:GetPivot().Position, point))
	self.heat -= dt
	return self.heat < 1
end

function Turret:Overheat(seconds)
	self.heat += seconds * 2
end

return Turret
