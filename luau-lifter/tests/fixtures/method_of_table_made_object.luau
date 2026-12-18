local Number = {}
Number.__index = Number

function Number.new(v)
	local self = {
		value = v,
	}
	setmetatable(self, Number)
	return self
end

function Number:Get()
	return self.value
end

return Number
