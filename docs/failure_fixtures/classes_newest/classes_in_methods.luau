local class A
	private _x
	function __init(self, x) self._x = x end
	function run(self)
		local a = self
		local class B
			private _y
			function __init(self, y) self._y = y end
			function run(self)
				local b = self
				local class C
					private _z
					function __init(self, z) self._z = z end
					private function _all(self) return a._x + b._y * 10 + self._z * 100 end
					function run(self)
						local function deep() return function() return self:_all() end end
						return deep()()
					end
				end
				return C(3):run()
			end
		end
		return B(2):run()
	end
end
print(A(1):run())
