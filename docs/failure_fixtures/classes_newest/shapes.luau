local PI = 3
const open class Shape
	public name
	private _tags
	function __init(self, name)
		self.name = name
		self._tags = {}
	end
	function area(self) return 0 end
	function tag(self, ...)
		for _, tag in { ... } do self._tags[tag] = true end
		return self
	end
	function has(self, tag) return self._tags[tag] == true end
	function __lt(a, b) return a:area() < b:area() end
	function __tostring(self) return self.name .. "=" .. self:area() end
end
local class Circle extends Shape
	public radius
	function __init(self, radius)
		Shape.__init(self, "circle")
		self.radius = radius
	end
	function area(self) return PI * self.radius ^ 2 end
end
local open class Rectangle extends Shape
	public width
	public height
	function __init(self, width, height, name)
		Shape.__init(self, name or "rectangle")
		self.width, self.height = width, height
	end
	function area(self) return self.width * self.height end
	function scale(self, factor)
		self.width *= factor
		self.height *= factor
	end
end
local class Square extends Rectangle
	function __init(self, side) Rectangle.__init(self, side, side, "square") end
	function fromArea(area) return Square(math.sqrt(area)) end
end
local shapes = { Circle(2), Rectangle(2, 5):tag("wide"), Square(3):tag("wide", "even"), Square.fromArea(16) }
table.sort(shapes, function(a, b) return a < b end)
local total = 0
for index, shape in shapes do
	total += shape:area()
	print(index, tostring(shape), shape:has("wide"), class.isa(shape, Rectangle), class.isa(shape, Square))
	if class.isa(shape, Rectangle) then
		shape:scale(2)
	end
end
print(total)
for _, shape in shapes do total -= shape:area() end
print(total)
