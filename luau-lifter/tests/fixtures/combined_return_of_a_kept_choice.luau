local function one(list)
	return 1
end
print(pcall(function()
	return (first() or {} and one(make()) and second() or third())
end))
