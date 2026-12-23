local cell = 1
local object = { k = 2 }
function object:step(amount)
	self.k += amount
	cell += 1
	return self.k, cell
end
print(bit32.lshift((if true then cell else 0), object:step(cell)))
