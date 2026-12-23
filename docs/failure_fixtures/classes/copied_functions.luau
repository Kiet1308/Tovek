local function clamp(v, lo, hi)
	if v < lo then return lo end
	if v > hi then return hi end
	return v
end
local function sq(x) return x * x end
class Slider
	public value
	public min
	public max
	function __init(self, min, max)
		self.min = min
		self.max = max
		self.value = min
	end
	function set(self, v)
		self.value = clamp(v, self.min, self.max)
		return self.value
	end
	function ratio(self)
		return sq((self.value - self.min) / (self.max - self.min))
	end
end
local s = Slider.new(0, 10)
print(s:set(5), s:ratio(), s:set(50), s:ratio(), s:set(-5), s:ratio())
