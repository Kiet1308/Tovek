local function level(value)
	if value then
		if low then
		elseif high then
		elseif first then
			value = 1
		else
			value += 1
		end
	end
	return value
end
print(level(3))
