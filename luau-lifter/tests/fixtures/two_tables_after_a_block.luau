do
	local b = {}
	local c = {}
	local d = source
	local one, two, three = values
end
local plain = { ((make() == 1 or false)), 2, [1] = 5e-324, "x", k = 3, more() }
local mixed = { (make()), ((more(1, 2) == true)), select("#", ...), [1] = 5e-324, "x", ["nil"] = tostring(true), more(4, 0) }
report(plain, mixed)
