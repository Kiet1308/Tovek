-- Two classes of one name, both still used below their blocks.
local A, B
do
	local class X
		public v
		function who(self)
			return "first" .. self.v
		end
	end
	A = X
end
do
	local class X
		public v
		function who(self)
			return "second" .. self.v .. A { v = 0 }:who()
		end
	end
	B = X
end
print(A { v = 1 }:who(), B { v = 2 }:who(), A == B)

-- A class in a method has a self of its own, and its private members other names.
local class Outer
	private _n
	function __init(self, n)
		self._n = n
	end
	function inner(self)
		local outer = self
		local class Inner
			private _extra
			function __init(self, n)
				self._extra = n
			end
			function sum(self)
				return self._extra + outer._n
			end
		end
		return Inner(5)
	end
end
print(Outer(1):inner():sum())

-- Its methods are in the bytecode, and nothing makes them.
local DEBUG = false
if DEBUG then
	local class Gone
		private _a
		function get(self)
			return self._a
		end
	end
	print(Gone)
end
