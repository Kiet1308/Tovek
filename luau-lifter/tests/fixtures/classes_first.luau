-- Classes as they were first: all of the script sees them, and `new` makes objects. Compiled with luau 736.
local function later()
	return Shape
end

open class Shape
	public _sides

	function __init(self, sides)
		self._sides = sides
	end

	function sides(self)
		return self._sides
	end
end

class Square extends Shape
	public size

	function __init(self, size)
		Shape.__init(self, 4)
		self.size = size
	end
end

class Plain
	public x
end

print(later() == Shape, Square.new(2):sides(), Plain.new({ x = 1 }).x)
