-- Curried calls building nested tables, each list ending in an open call.
local order = {}
local function mk(name) return function(p) order[#order+1] = name; local n = 0 for k, v in p do n += 1 end return {name=name, n=n, p=p} end end
local function create(c) return function(p) local i = mk(c)(p) return i end end
local G = { new = function(...) order[#order+1] = "new" .. select("#", ...) return {...} end }
local function many() return create("x")({}), create("y")({}) end
local function init(a)
	return create("S")({
		Name = "R", A = G.new(1), B = a,
		create("I")({
			Name = "T", C = G.new(1, 2), D = a,
			create("F")({ Name = "IB", E = G.new(), create("L")({ Name = "Icon", H = G.new(3) }) }),
			create("F2")({ Name = "TB", P = G.new(4), create("U")({ Q = G.new(5) }), create("V")({ Z = a }), many() }),
		}),
		Parent = a,
	})
end
local function dump(t, d) if type(t) ~= "table" then return tostring(t) end local ks = {} for k in t do ks[#ks+1] = tostring(k) end table.sort(ks) local o = {} for _, k in ks do local v = t[k]; if v == nil then v = t[tonumber(k)] end o[#o+1] = k .. "=" .. dump(v, d + 1) end return "{" .. table.concat(o, ",") .. "}" end
print(dump(init(7), 0)) print(table.concat(order, " "))
do
local log = {}
local function g(...) log[#log + 1] = select("#", ...) return #log end
local function create(c) return function(d) log[#log + 1] = c d.c = c return d end end
local T = {
	K = g(1), J = g(1, 2),
	create("A")({ N = g(), create("B")({ M = g(), L = g(3) }) }),
	create("C")({ N = g(), O = g(), create("D")({ M = g() }) }),
}
local function q() return T end
local function dump(t) if type(t) ~= "table" then return tostring(t) end local ks = {} for k in t do ks[#ks + 1] = tostring(k) end table.sort(ks) local o = {} for _, k in ks do local v = t[k] if v == nil then v = t[tonumber(k)] end o[#o + 1] = k .. "=" .. dump(v) end return "{" .. table.concat(o, ",") .. "}" end
print(dump(q())) print(table.concat(log, " "))
end
