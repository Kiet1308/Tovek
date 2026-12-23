class Vec
	public x
	public y
	function __init(self, x, y) self.x = x self.y = y end
	function __add(a, b) return Vec.new(a.x + b.x, a.y + b.y) end
	function __sub(a, b) return Vec.new(a.x - b.x, a.y - b.y) end
	function __mul(a, b)
		if type(a) == "number" then return Vec.new(a * b.x, a * b.y) end
		if type(b) == "number" then return Vec.new(a.x * b, a.y * b) end
		return a.x * b.x + a.y * b.y
	end
	function __div(self, k) return Vec.new(self.x / k, self.y / k) end
	function __idiv(self, k) return Vec.new(self.x // k, self.y // k) end
	function __mod(self, k) return Vec.new(self.x % k, self.y % k) end
	function __pow(self, k) return Vec.new(self.x ^ k, self.y ^ k) end
	function __unm(self) return Vec.new(-self.x, -self.y) end
	function __len(self) return 2 end
	function __eq(self, other) return self.x == other.x and self.y == other.y end
	function __lt(self, other) return self.x < other.x end
	function __le(self, other) return self.x <= other.x end
	function __concat(self, other) return tostring(self) .. "|" .. tostring(other) end
	function __tostring(self) return "(" .. self.x .. ", " .. self.y .. ")" end
	function __call(self, k) return self.x * k end
	function __iter(self)
		local i = 0
		return function()
			i += 1
			if i == 1 then return "x", self.x elseif i == 2 then return "y", self.y end
		end
	end
end
local a, b = Vec.new(6, 8), Vec.new(2, 3)
print(tostring(a + b), tostring(a - b), a * b, tostring(2 * a), tostring(a * 2))
print(tostring(a / 2), tostring(a // 4), tostring(a % 4), tostring(b ^ 2), tostring(-a), #a)
print(a == b, a ~= b, a < b, a <= b, a > b, a >= b, Vec.new(1, 2) == Vec.new(1, 2))
print(a .. b, a .. "s", "s" .. b, a(10))
for k, v in a do print(k, v) end
