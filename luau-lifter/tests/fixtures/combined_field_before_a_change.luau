local cell = 1
local object = { k = 2 }
function object:step(amount)
	self.k += amount
	cell += 1
	return self.k, cell
end
object.Name, object[1] = (if true then cell else nil), object:step(10)
print(object.Name, object[1], cell)
