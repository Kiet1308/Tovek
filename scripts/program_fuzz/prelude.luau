-- What a program of program_fuzz.py finds as globals. `log` writes all it is given.
function T(...)
	log("T", ...)
	return ...
end
local count = 0
function Cnt()
	count += 1
	return count
end
function Num(value)
	if type(value) == "number" and value == value and value > -1e9 and value < 1e9 then
		return value
	end
	return 3
end
function Vals(size)
	local list = {}
	for i = 1, math.clamp(Num(size), 0, 9) do
		list[i] = i * 11
	end
	return unpack(list)
end
function Iter(size)
	local at = 0
	log("iter", size)
	return function(state, key)
		at += 1
		if at > size then
			log("iter end")
			return nil
		end
		return at, (key or 0) + at, state
	end, "state", 0
end
local class = {}
local meta = {}
function New(value)
	return setmetatable({ value = value, log = 0 }, meta)
end
local function num(value)
	return if type(value) == "table" then rawget(value, "value") or 1 else Num(value)
end
meta.__index = function(self, key)
	if class[key] then
		return class[key]
	end
	log("index", key)
	return if key == "zero" then nil else 5
end
meta.__newindex = function(self, key, value)
	log("newindex", key, value)
	rawset(self, "value", num(rawget(self, "value")) + 1)
end
for name, operate in {
	add = function(a, b) return a + b end, sub = function(a, b) return a - b end, mul = function(a, b) return a * b % 1000 end,
	div = function(a, b) return a / b end, mod = function(a, b) return a % b end, idiv = function(a, b) return a // b end,
	pow = function(a, b) return a + b * 2 end,
} do
	meta["__" .. name] = function(a, b)
		log(name, a, b)
		return New(operate(num(a), num(b)))
	end
end
meta.__concat = function(a, b)
	log("concat", a, b)
	return "c" .. num(a) .. num(b)
end
meta.__unm = function(a)
	log("unm")
	return New(-num(a))
end
meta.__len = function(a)
	log("len")
	return num(a) // 1
end
meta.__eq = function(a, b)
	log("eq")
	return num(a) == num(b)
end
meta.__lt = function(a, b)
	log("lt")
	return num(a) < num(b)
end
meta.__le = function(a, b)
	log("le")
	return num(a) <= num(b)
end
meta.__call = function(self, ...)
	log("call", ...)
	return num(self), ...
end
meta.__tostring = function(self)
	return "obj" .. num(self)
end
meta.__iter = function(self)
	log("__iter")
	return Iter(3)
end
function class:add(value)
	log("add", value)
	rawset(self, "value", num(rawget(self, "value")) + num(value))
	return self
end
function class:get(...)
	return num(self), ...
end
function class:child(name)
	log("child", name)
	return New(num(self) + 1)
end
function class:each(run)
	for i = 1, 3 do
		run(i, self)
	end
	return self
end
function class:fail(what)
	error(what)
end
