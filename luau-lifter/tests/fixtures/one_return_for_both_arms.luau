local module = {}

function module.connected(self, list)
	local object = setmetatable({}, module)
	if list then
		object.signal = list.signal
		object.connection = list.changed:Connect(function(...)
			print(...)
		end)
	else
		object.direct = true
	end
	return object
end

function module.leaving(self, list)
	local object = setmetatable({}, module)
	if list then
		object.signal = list.signal
		return object
	end
	object.direct = true
	return object
end

function module.chained(self, kind)
	if kind == 1 then
		self.first = 1
	elseif kind == 2 then
		self.second = 2
	end
	return self
end

function module.described(self, value)
	return value, if value == nil then "missing" else "present"
end

return module
