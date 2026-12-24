local Winch = { prototype = {} }

function Winch.prototype:ReelIn(metres)
	self.rope -= metres
end

function Winch.extend()
	function Winch.prototype:PayOut(metres)
		self.rope += metres
	end
end

function Winch.prototype:GetScale(now)
	return self.rope / now
end

return Winch
