local function pick(value)
	if bit32.btest(value, -1) then
		return value % 1
	end
	return never(0, 100)
end
pick(1)
print((pick(3)))
