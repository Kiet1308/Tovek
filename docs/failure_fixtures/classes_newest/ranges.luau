local class Range
	private _first
	private _last
	private _step
	function __init(self, first, last, step)
		self._first = first
		self._last = last
		self._step = step or 1
	end
	function __iter(self)
		local value = self._first - self._step
		return function()
			value += self._step
			if self._step > 0 and value > self._last or self._step < 0 and value < self._last then
				return nil
			end
			return value
		end
	end
	function __len(self) return math.max(0, (self._last - self._first) // self._step + 1) end
	function __concat(a, b) return tostring(a) .. "&" .. tostring(b) end
	function __tostring(self) return `[{self._first}..{self._last}]` end
	function __call(self, callback, ...)
		for value in self do callback(value, ...) end
		return self
	end
	function map(self, callback)
		return coroutine.wrap(function()
			for value in self do coroutine.yield(callback(value)) end
		end)
	end
	function collect(self)
		local values = {}
		for value in self do values[#values + 1] = value end
		return values
	end
end
local r = Range(1, 5)
print(#r, table.concat(r:collect(), " "), #Range(10, 1, -3), table.concat(Range(10, 1, -3):collect(), " "))
print(r .. Range(2, 3), tostring(r))
r(function(value, a) print(value, a) end, "x")
local squares = r:map(function(v) return v * v end)
print(squares(), squares(), squares())
