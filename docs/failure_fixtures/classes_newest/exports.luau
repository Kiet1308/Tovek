local Players = { count = 3 }
export local limit = 10
export const NAME = "shop"
export local count, last = 0, nil
export local onChange = nil
local hidden = 5

export function add(n)
	count += n
	last = n
	if onChange then onChange(count, last) end
	return count
end

export class Item
	public name
	private _price
	function __init(self, name, price)
		self.name = name
		self._price = price
	end
	function describe(self) return NAME .. ":" .. self.name .. count .. "/" .. self._price end
	function copy(self) return Item(self.name, self._price) end
end

export function twice(n)
	limit = n * hidden
	return add(n) + add(n)
end
onChange = function(a, b) print("changed", a, b) end
print(limit, add(2), twice(4), limit, last)
local item = Item("rope", 5)
print(item:describe(), Players.count)
print((pcall(function() return item:copy():describe() end)))
if limit > 3 then
	limit = nil
	count = count * 2
end
print(limit, count)
