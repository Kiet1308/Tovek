-- Compiled with luau 751: luau-compile --binary -O1 -g1 --fflags=DebugLuauUserDefinedClasses=true, and at -O0 -g0 and -O2 -g2.
local log = {}

local open class Entity
	public name: string
	public hp: number

	function __init(self, name, hp)
		self.name = name
		self.hp = hp
	end

	function describe(self)
		return self.name .. " " .. self.hp
	end

	function __tostring(self)
		return "<" .. self.name .. ">"
	end
end

local class Boss extends Entity
	public phase
	private _rage
	private _seen

	function __init(self, name, rage)
		Entity.__init(self, name, 100)
		self.phase = 1
		self._rage = rage
		self._seen = {}
	end

	function getRage(self)
		return self._rage
	end

	function describe(self)
		return Entity.describe(self) .. "!"
	end

	private function _note(self, what)
		self._seen[#self._seen + 1] = what
		return #self._seen
	end

	function hit(self, amount)
		self.hp -= amount
		self._rage += 1
		return self:_note("hit"), function()
			return self._rage
		end
	end

	function angrier(self, other)
		return self._rage > other._rage
	end
end

class Pair
	public first
	public second

	function of(a, b)
		return Pair { first = a, second = b }
	end

	function __add(a, b)
		return Pair { first = a.first + b.first, second = a.second + b.second }
	end
end

local Node
class Node
	public value
	public next

	function push(self, value)
		return Node { value = value, next = self }
	end
end

local boss = Boss("Dragon", 3)
local count, rage = boss:hit(10)
print(tostring(boss), boss:describe(), count, rage(), boss:getRage())
local pair = Pair.of(1, 2) + Pair.of(3, 4)
print(pair.first, pair.second, boss:angrier(Boss("Imp", 0)))

local node = Node { value = 1 }
node = node:push(2)
print(node.value, node.next.value, class.isa(boss, Entity), Node({ value = 3 }).value)

return { Boss = Boss, make = function(base)
	local class Extra extends base
		public extra
	end
	return Extra
end }
