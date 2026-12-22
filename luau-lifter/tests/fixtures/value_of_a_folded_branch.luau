local value = if false then math.huge else 0 / 0
print(value)
local list = { 1, if false then math.huge else 0 / 0 }
print(list)
