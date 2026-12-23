local scale = 5
export local limit = 10
export const NAME = "shop"
export local count, last = 0, nil
export local onChange = nil

export function add(n)
	count += n
	last = n
	if onChange then
		onChange(count, last)
	end
	return count
end

export function sum(n)
	if n <= 0 then
		return 0
	end
	return n + sum(n - 1)
end

export class Item
	public name
	function describe(self)
		return NAME .. ":" .. self.name .. count
	end
	function copy(self)
		return Item { name = self.name }
	end
end

export function raise(n)
	limit = n * scale
	return add(n) + add(n)
end

onChange = function(a, b)
	print("changed", a, b)
end
print(limit, add(2), raise(4), limit, last, sum(4))
print(Item { name = "rope" }:describe())
