local function open()
	return values(list)
end
local function quiet(_)
	open()
end
print({ open(), k = quiet(1), 3 })
