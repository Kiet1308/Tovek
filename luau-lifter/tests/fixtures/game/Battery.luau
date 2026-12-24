local Heat = require(script.Parent.Heat)
local Battery = {}

function Battery.fire(turret, targetPosition, deltaTime)
	if turret:AimAt(targetPosition, deltaTime) then
		turret:Overheat(Heat.share(targetPosition.Y, "ember"))
	end
end

return Battery
