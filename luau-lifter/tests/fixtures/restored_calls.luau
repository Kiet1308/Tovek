-- Helpers whose code Luau -O2 puts in place of their calls, one way each.
local sink = ...

-- Arguments the compiler folds away, or drops a branch for.
local function noise(x, y, seed, scale, raw)
	local seed = seed or 0
	local scale = scale or 1
	if not raw then
		return sink.noise(x / scale + seed * 17 + 618, y / scale - seed * seed) * 0.5 + 0.5
	else
		return sink.noise(x / scale + seed * 17 + 618, y / scale - seed * seed)
	end
end
function sink.terrain(x, y)
	return noise(x, y) + noise(x, y, 5, 40) + noise(x, 0, 9, 7, true), noise(y, x, nil, 3)
end

-- Ways that meet with different values.
local function clamped(a, low, high)
	local result
	if a < low then result = low elseif a > high then result = high else result = a end
	return result * result
end
function sink.clamps(a, b, c)
	local first = clamped(a, b, c)
	local second = clamped(c, a, b)
	return first - second
end

-- A string joined to a constant, and fields of a table template.
local function check(condition, what)
	if not condition then error("bad " .. what) end
end
local function vector(x, y) return { x = x, y = y } end
function sink.checks(a, b)
	check(a > b, "order")
	check(a ~= 0, "divisor")
	return vector(0, 1), vector(a, 0), vector(b, a)
end

-- A short loop the compiler writes out, and one it keeps.
local function fill(size, value)
	local list = {}
	for index = 1, size do list[index] = value end
	return list
end
function sink.lists(count, value)
	return fill(3, value), fill(count, 0)
end

-- A function made by a function, and a call within a copied call.
local function getter(value) return function() return value end end
local function twice(x) return x * 2 end
local function wrapped(x)
	local doubled = twice(x)
	sink.seen(doubled)
	return getter(doubled)
end
function sink.make(a, b)
	return wrapped(a), getter(b), wrapped(b)
end

-- A variable the function shares and changes.
local count = 0
local function bump(by)
	count = count + by
	if count >= 100 then count = 0 end
	return count
end
function sink.bump(a) return bump(a) + bump(1) end

-- Results that go into locals the caller has.
local function joined(a, b, c, d) return function(...) return sink.run(a, b, c, d, ...) end end
function sink.either(a, b)
	return sink.new("either", function(done, failed, stop)
		local good = done
		if a then good = joined("good", a, done, failed) end
		local bad = failed
		if b then bad = joined("bad", b, done, failed) end
		stop(function() sink.seen(good, bad) end)
	end)
end

return sink
