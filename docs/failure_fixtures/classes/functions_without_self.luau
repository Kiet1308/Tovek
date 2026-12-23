class Bag
	public items
	function get(self, k) return self.items[k] end
	function merge(a, b)
		local out = {}
		for k, v in a.items do out[k] = v end
		for k, v in b.items do out[k] = v end
		return Bag.new { items = out }
	end
	function keys(self)
		local out = {}
		for k in self.items do out[#out + 1] = k end
		table.sort(out)
		return out
	end
	function map(self, f)
		local out = {}
		for k, v in self.items do out[k] = f(v, k) end
		return Bag.new { items = out }
	end
end
local a, b = Bag.new { items = { x = 1, y = 2 } }, Bag.new { items = { y = 3, z = 4 } }
local c = Bag.merge(a, b)
print(table.concat(c:keys(), ","), c:get("y"), c:map(function(v, k) return k .. v end):get("z"))
print(a:merge(b):get("z"))
