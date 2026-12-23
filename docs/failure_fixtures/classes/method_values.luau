class M
	public v
	function f(self, x) return self.v + (x or 0) end
	function g(self) return self.f, self end
end
local m = M.new { v = 5 }
local f, o = m:g()
print(f(o, 1), M.f == m.f, m.f == f)
local bound = function(...) return m.f(m, ...) end
print(bound(2), pcall(m.f), pcall(M.f, { v = 9 }, 1))
print(select("#", m:g()))
print((m:g()) == M.f)
m.v = nil
print((pcall(m.f, m)))
print(m.v)
