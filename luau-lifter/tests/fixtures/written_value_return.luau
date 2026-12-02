local function resolve(value, default)
	if value == nil then
		return default
	end
	if typeof(value) == "function" then
		local result = value()
		if typeof(result) == "number" then
			return result
		end
		warn("bad")
		return default
	end
	return default
end
return resolve
