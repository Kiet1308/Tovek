local Crane = {}

function Crane.lift(winch, metres)
	winch:ReelIn(metres)
	winch:PayOut(metres / 2)
end

function Crane.look(model, now)
	return model:GetScale(now)
end

return Crane
