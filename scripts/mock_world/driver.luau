-- The mock world. Every global, member and result the script did not make is a
-- mock named by how it was reached; a seed turns some of them into plain values
-- (a string of the script, a number, nil). What a script does with them is the
-- trace. Functions it hands out or returns are called with mocks in turn.
--
-- A property is read anew after each event (`@12` in its name), so a read that
-- moved across a call shows. What Tovek takes for data (`UDim2.new`) is no event.
local C = ...
local hash, make, ismock, event, stop, keys, run, iter = C.hash, C.make, C.ismock, C.event, C.stop, C.keys, C.run, C.iter
local SEED, WORDS = C.seed, C.words
local type, typeof, tostring, select, rawget, rawset, getmetatable, setmetatable, unpack, next =
	type, typeof, tostring, select, rawget, rawset, getmetatable, setmetatable, table.unpack, next
local format, gsub, sub, match, lower, concat, floor = string.format, string.gsub, string.sub, string.match, string.lower, table.concat, math.floor
local rep, rtable = string.rep, table

local EVENTS, TASKS, TOTAL = 300, 120, 6000
local epoch, count, total, over = 0, 0, 0, false
local PATH, STATIC, STORE, CACHE, KINDS = {}, {}, {}, {}, {}
local NIL = {}
local Q = {}

local SURE = {}
for _, w in { "require", "get", "new", "wait", "clone", "create", "on", "set", "fire", "play", "add", "remove", "connect", "update", "init", "start", "stop", "load", "make", "spawn", "show", "hide", "open", "close", "render", "apply", "bind", "destroy", "find", "from", "invoke", "tween", "once", "call", "emit", "register", "use", "handle", "is", "has", "can", "do", "run", "reset", "clear", "enable", "disable", "toggle", "disconnect", "cancel", "to" } do
	SURE[w] = true
end

local function short(path)
	if #path > 150 then
		return "#" .. format("%x", hash(path)) .. sub(path, -40)
	end
	return path
end

local function proxy(path, static)
	path = short(path)
	local p = CACHE[path]
	if not p then
		p = make(path)
		CACHE[path] = p
		PATH[p] = path
		STATIC[p] = static
	end
	return p
end

local function sure(key)
	return SURE[lower(match(key, "^%a%l*") or "")]
end

-- How many of a hundred reads give another mock: the rest are plain values, which end most functions early.
local DEEP = if SEED == 0 then 100 else ({ 93, 86, 75, 60 })[(SEED - 1) % 4 + 1]
local FLAG = { enabled = true, visible = true, disabled = true, active = true }

local function value(path, key, static)
	if static or SEED == 0 or sure(key) then
		return proxy(path, static)
	end
	path = short(path)
	local c = KINDS[path]
	if c ~= nil then
		if c == NIL then
			return nil
		end
		return c
	end
	local h = hash(path)
	local r = h % 100
	h = floor(h / 100)
	local v
	if FLAG[lower(match(key, "^%a%l*") or "")] then
		r = 68 + r % 12
	elseif r < DEEP then
		r = 0
	else
		r = 60 + (r * 7 + h) % 40
	end
	if r < 60 then
		v = proxy(path)
	elseif r < 68 then
		v = nil
	elseif r < 74 then
		v = false
	elseif r < 80 then
		v = true
	elseif r < 90 then
		v = h % 9 - 1
		if h % 5 == 0 then
			v += 0.5
		end
	else
		v = #WORDS > 0 and WORDS[h % #WORDS + 1] or "word"
	end
	KINDS[path] = if v == nil then NIL else v
	return v
end

local function clean(s)
	s = gsub(s, "%f[%w][sd]:%-?%d+: ", "")
	s = gsub(s, "missing argument (#%d+ to '%w+') %((%w+) expected%)", "invalid argument %1 (%2 expected, got nil)")
	-- The compiler turns `2 * x` around where it knows `x` for a number.
	s = gsub(s, "%((%w+)%) on (%w+) and (%w+)", function(operation, a, b)
		if (operation == "mul" or operation == "add") and b < a then
			a, b = b, a
		end
		return "(" .. operation .. ") on " .. a .. " and " .. b
	end)
	-- Where a table or a userdata lies in memory is no behaviour of the script.
	s = gsub(s, "(%l+: 0x)%x+", "%1")
	return (gsub(s, "%f[%w][sd]:%-?%d+:", "s:N:"))
end

-- The whole content of a table as one number, for the parts a trace line leaves out.
local ser
local budget = 0
local function digest(v, depth)
	if type(v) ~= "table" then
		return ser(v, 9)
	end
	budget -= 1
	if depth > 6 or budget < 0 then
		return "{}"
	end
	local ks, out = keys(v), {}
	for i = 1, #ks do
		budget -= 1
		if budget < 0 then
			break
		end
		out[i] = ser(ks[i], 9) .. "=" .. digest(rawget(v, ks[i]), depth + 1)
	end
	rtable.sort(out)
	return "{" .. format("%x", hash(concat(out, ","))) .. "}"
end

function ser(v, depth)
	local t = type(v)
	if t == "userdata" then
		if ismock(v) then
			return "<" .. PATH[v] .. ">"
		end
		return "userdata"
	elseif t == "string" then
		v = clean(v)
		if #v > 120 then
			return format("%q", sub(v, 1, 100)) .. "#" .. #v .. format("%x", hash(v))
		end
		return format("%q", v)
	elseif t == "number" then
		if v ~= v then
			return "nan"
		end
		return format("%.17g", v)
	elseif t == "vector" then
		return format("V(%.9g,%.9g,%.9g)", v.x, v.y, v.z)
	elseif t == "table" then
		local ks = keys(v)
		if #ks == 0 then
			return "{}"
		end
		if depth >= 9 then
			return "{" .. #ks .. "}"
		elseif depth >= 2 then
			budget = 3000
			return "{" .. #ks .. ":" .. digest(v, 0) .. "}"
		end
		local out, loose = {}, {}
		for i = 1, #ks do
			if i > 24 then
				budget = 60000
				out[i] = "..." .. #ks .. digest(v, 0)
				break
			end
			local k = ks[i]
			local kt = type(k)
			local s = (kt == "string" and k or "[" .. ser(k, 2) .. "]") .. "=" .. ser(rawget(v, k), depth + 1)
			if kt == "table" or kt == "function" or kt == "thread" then
				loose[#loose + 1] = s
			else
				out[#out + 1] = s
			end
		end
		rtable.sort(loose)
		rtable.move(loose, 1, #loose, #out + 1, out)
		return "{" .. concat(out, ",") .. "}"
	elseif t == "function" then
		return "fn"
	elseif t == "thread" then
		return "thread"
	elseif t == "buffer" then
		local n = buffer.len(v)
		return "buffer" .. n .. ":" .. format("%x", hash(buffer.readstring(v, 0, math.min(n, 4096))))
	end
	return tostring(v)
end

local function text(v)
	if ismock(v) then
		return PATH[v]
	end
	return ser(v, 1)
end

local function list(...)
	local n = select("#", ...)
	local out = table.create(n)
	for i = 1, n do
		out[i] = ser((select(i, ...)), 0)
	end
	return concat(out, ", ")
end

local function happen(s)
	if over then
		error("LIMIT", 0)
	end
	epoch += 1
	count += 1
	total += 1
	event(s)
	if count > EVENTS or total > TOTAL then
		over = true
		event("LIMIT")
		stop()
		error("LIMIT", 0)
	end
end

local function queue(f, ...)
	if #Q < TASKS then
		Q[#Q + 1] = { f, select("#", ...), ... }
	end
end

local function collect(v, depth)
	local t = type(v)
	if t == "function" then
		queue(v)
	elseif t == "table" and depth < 2 then
		local ks = keys(v)
		for i = 1, #ks do
			if i > 200 then
				break
			end
			collect(rawget(v, ks[i]), depth + 1)
		end
	end
end

local LISTS = { GetChildren = true, GetDescendants = true, GetPlayers = true, GetTagged = true, QueryDescendants = true, GetPlayingAnimationTracks = true, GetPartsInPart = true }

-- What Tovek takes for data: a value made of its arguments alone.
local DATA = {}
for lib, names in {
	Vector2 = "new", UDim = "new", NumberRange = "new", NumberSequence = "new", NumberSequenceKeypoint = "new", ColorSequence = "new",
	ColorSequenceKeypoint = "new", TweenInfo = "new", Rect = "new", Ray = "new", PhysicalProperties = "new", BrickColor = "new",
	UDim2 = "new fromScale fromOffset", Color3 = "new fromRGB fromHSV fromHex",
	CFrame = "new Angles fromEulerAnglesXYZ fromEulerAnglesYXZ fromOrientation lookAt",
} do
	for name in string.gmatch(names, "%w+") do
		DATA[lib .. "." .. name] = true
	end
end

local MAKERS = { Instance = true, Random = true, RaycastParams = true, OverlapParams = true }

local function call(name, key, ...)
	if DATA[name] then
		return proxy(name .. "(" .. list(...) .. ")")
	end
	happen(name .. "(" .. list(...) .. ")")
	for i = 1, select("#", ...) do
		collect((select(i, ...)), 0)
	end
	local id = name .. "()@" .. epoch
	if LISTS[key] then
		return { proxy(id .. ".1"), proxy(id .. ".2") }
	end
	if SEED == 0 then
		return proxy(id)
	end
	-- The constructors of the engine give one thing.
	if MAKERS[match(name, "^(%u%w*)%.new%w*$") or ""] then
		return value(id, key)
	end
	local h = hash(id .. "#n") % 12
	local first = lower(match(key, "^%a%l*") or "")
	if first == "is" or first == "has" or first == "can" then
		return h % 2 == 0
	elseif first == "find" and h % 3 == 0 then
		return nil
	elseif h == 0 then
		return
	elseif h == 1 then
		return value(id, key), value(id .. "r2", "")
	elseif h == 2 then
		return value(id, key), value(id .. "r2", ""), value(id .. "r3", "")
	end
	return value(id, key)
end

local function index(p, k)
	local store = STORE[p]
	if store then
		local v = store[k]
		if v ~= nil then
			if v == NIL then
				return nil
			end
			return v
		end
	end
	if k == nil then
		return nil
	end
	local ks = type(k) == "string" and k or "[" .. text(k) .. "]"
	local static = STATIC[p]
	local path = PATH[p] .. "." .. ks
	if not static then
		path ..= "@" .. epoch
	end
	return value(path, ks, static)
end

local function assign(p, k, v)
	happen(PATH[p] .. "." .. (type(k) == "string" and k or "[" .. ser(k, 1) .. "]") .. " = " .. ser(v, 0))
	local store = STORE[p]
	if not store then
		store = {}
		STORE[p] = store
	end
	if k ~= nil and k == k then
		store[k] = if v == nil then NIL else v
	end
	collect(v, 0)
end

local function walk(p)
	local i = 0
	return function()
		i += 1
		if i > 2 then
			return nil
		end
		return if SEED % 2 == 0 then i else proxy(PATH[p] .. ".key" .. i), index(p, i)
	end
end

local function binary(op)
	return function(a, b)
		-- The compiler turns `2 * x` around where it knows `x` for a number.
		if (op == "*" or op == "+") and type(a) == "number" then
			a, b = b, a
		end
		return proxy("(" .. text(a) .. op .. text(b) .. ")")
	end
end

local function less(a, b)
	return hash("(" .. text(a) .. "<" .. text(b) .. ")") % 2 == 0
end

local function str(v)
	if ismock(v) then
		return "<" .. PATH[v] .. ">"
	end
	return v
end

local function num(v)
	if ismock(v) then
		return hash(PATH[v]) % 7
	end
	return v
end

local meta = {
	__index = index,
	__newindex = assign,
	__call = function(p, ...)
		return call(PATH[p], match(PATH[p], "([%w_]+)@?%d*$") or "", ...)
	end,
	__iter = walk,
	__add = binary("+"),
	__sub = binary("-"),
	__mul = binary("*"),
	__div = binary("/"),
	__idiv = binary("//"),
	__mod = binary("%"),
	__pow = binary("^"),
	__unm = function(a)
		return proxy("-(" .. text(a) .. ")")
	end,
	__len = function(a)
		return if SEED == 0 then 2 else hash(PATH[a] .. "#") % 4
	end,
	__lt = less,
	__le = function(a, b)
		return not less(b, a)
	end,
	__concat = function(a, b)
		return str(a) .. str(b)
	end,
	__tostring = str,
	__metatable = "locked",
}

local env = {}
local R = {}

local function each(f, n, ...)
	local out = { ... }
	for i = 1, n do
		out[i] = f(out[i])
	end
	return unpack(out, 1, n)
end

local lib = {}
for _, name in { "math", "string", "table", "bit32", "utf8", "coroutine", "buffer", "vector" } do
	local real, t = getfenv()[name], {}
	for _, k in keys(real) do
		t[k] = real[k]
	end
	lib[name] = t
	R[name] = t
end
for k, f in lib.math do
	if type(f) == "function" then
		lib.math[k] = function(...)
			return f(each(num, select("#", ...), ...))
		end
	end
end
lib.math.random = function(...)
	happen("math.random(" .. list(...) .. ")")
	local a, b = num((...)), num((select(2, ...)))
	local h = hash("random" .. epoch)
	if a == nil then
		return h % 1000 / 1000
	elseif b == nil then
		a, b = 1, a
	end
	return if b < a then a else a + h % (b - a + 1)
end
lib.math.randomseed = function(...)
	happen("math.randomseed(" .. list(...) .. ")")
end
for k, f in lib.bit32 do
	lib.bit32[k] = function(...)
		return f(each(num, select("#", ...), ...))
	end
end
local numeric = { sub = true, rep = true, byte = true, char = true }
for k, f in lib.string do
	lib.string[k] = function(a, ...)
		if numeric[k] then
			return f(if k == "char" then num(a) else str(a), each(num, select("#", ...), ...))
		end
		return f(str(a), each(str, select("#", ...), ...))
	end
end
local function plain(v)
	local t = type(v)
	if t == "userdata" then
		return str(v)
	elseif t == "table" then
		local mt = getmetatable(v)
		if type(mt) == "table" and rawget(mt, "__tostring") then
			return tostring(v)
		end
		return "table"
	elseif t == "function" or t == "thread" then
		return t
	end
	return v
end
lib.string.format = function(fmt, ...)
	fmt = str(fmt)
	local numbers = type(fmt) == "string" and match(fmt, "%%[%d%.%-+ #]*[dfgxXiucoeE]")
	return format(fmt, each(function(v)
		if ismock(v) then
			return if numbers then hash(PATH[v]) % 10 else str(v)
		end
		return plain(v)
	end, select("#", ...), ...))
end
for k, f in lib.utf8 do
	if type(f) == "function" then
		lib.utf8[k] = function(...)
			return f(each(str, select("#", ...), ...))
		end
	end
end
for k, f in lib.table do
	-- It takes values and no table, and counts how many.
	if k == "pack" then
		continue
	end
	lib.table[k] = function(t, ...)
		if ismock(t) then
			if k == "unpack" then
				return index(t, 1), index(t, 2)
			end
			-- The library gives as many results as it does for a table.
			local result = call("table." .. k, k, t, ...)
			if k == "insert" or k == "sort" or k == "clear" then
				return
			end
			return result
		end
		return f(t, ...)
	end
end
lib.table.concat = function(t, ...)
	if ismock(t) then
		return (call("table.concat", "concat", t, ...))
	end
	local copy = t
	if type(t) == "table" then
		copy = {}
		for i = 1, #t do
			copy[i] = str(t[i])
		end
	end
	return concat(copy, each(str, select("#", ...), ...))
end
lib.table.foreach = function(t, f)
	for k, v in t do
		local r = f(k, v)
		if r ~= nil then
			return r
		end
	end
	return nil
end
R.unpack = lib.table.unpack
for _, k in { "X", "Y", "Z" } do
	lib.vector[k] = nil
end

local function xyz(a)
	return a == nil or type(a) == "number"
end
R.Vector3 = setmetatable({
	new = function(x, y, z)
		if xyz(x) and xyz(y) and xyz(z) then
			return vector.create(x or 0, y or 0, z or 0)
		end
		return proxy("Vector3.new(" .. list(x, y, z) .. ")")
	end,
	zero = vector.create(0, 0, 0),
	one = vector.create(1, 1, 1),
	xAxis = vector.create(1, 0, 0),
	yAxis = vector.create(0, 1, 0),
	zAxis = vector.create(0, 0, 1),
}, {
	__index = function(_, k)
		return proxy("Vector3." .. tostring(k), true)
	end,
})

local TYPES = { "Instance", "Instance", "Instance", "table", "string", "number", "function", "EnumItem", "boolean", "CFrame", "Instance", "table" }
local BASIC = { table = true, string = true, number = true, ["function"] = true, boolean = true }
R.typeof = function(...)
	local v = ...
	if ismock(v) then
		if SEED == 0 or STATIC[v] then
			return "Instance"
		end
		return TYPES[hash(PATH[v] .. "?t") % #TYPES + 1]
	elseif type(v) == "vector" then
		return "Vector3"
	end
	return typeof(...)
end
R.type = function(...)
	if ismock((...)) then
		local t = R.typeof(...)
		return if BASIC[t] then t else "userdata"
	end
	return type(...)
end
R.tostring = function(...)
	return tostring(plain(...))
end
R.tonumber = function(v, ...)
	if ismock(v) then
		return hash(PATH[v]) % 10
	end
	return tonumber(v, ...)
end
R.print = function(...)
	call("print", "print", ...)
end
R.warn = function(...)
	call("warn", "warn", ...)
end
for _, k in { "error", "assert", "pcall", "xpcall", "select", "rawequal", "newproxy", "_VERSION" } do
	R[k] = getfenv()[k]
end
R.rawget = function(t, k)
	if ismock(t) then
		return index(t, k)
	end
	return rawget(t, k)
end
R.rawset = function(t, k, v)
	if ismock(t) then
		assign(t, k, v)
		return t
	end
	return rawset(t, k, v)
end
R.rawlen = function(t)
	return if ismock(t) then #t else rawlen(t)
end
R.setmetatable = function(t, mt)
	if ismock(t) or ismock(mt) then
		happen("setmetatable(" .. list(t, mt) .. ")")
		return t
	end
	return setmetatable(t, mt)
end
R.getmetatable = function(t)
	if ismock(t) then
		return proxy("meta(" .. PATH[t] .. ")")
	end
	return getmetatable(t)
end
R.ipairs = function(t)
	if ismock(t) then
		return function(_, i)
			if i < 2 then
				return i + 1, index(t, i + 1)
			end
			return nil
		end, t, 0
	end
	return ipairs(t)
end
R.pairs = function(t)
	if ismock(t) then
		return walk(t)
	elseif type(t) ~= "table" then
		return pairs(t)
	end
	return iter(t)
end
local ORDER = {}
R.next = function(t, k)
	if ismock(t) then
		if k == nil then
			return 1, index(t, 1)
		end
		return nil
	elseif type(t) ~= "table" then
		return next(t, k)
	end
	local o = ORDER[t]
	if k == nil or not o then
		local ks = keys(t)
		o = { ks, {} }
		for i = 1, #ks do
			o[2][ks[i]] = i
		end
		ORDER[t] = o
	end
	local i = if k == nil then 0 else o[2][k]
	if not i then
		return next(t, k)
	end
	while true do
		i += 1
		local key = o[1][i]
		if key == nil then
			return nil
		end
		local v = rawget(t, key)
		if v ~= nil then
			return key, v
		end
	end
end
R.require = function(...)
	local id = ...
	happen("require(" .. list(...) .. ")")
	return proxy("require(" .. text(id) .. ")")
end

local function start(name, f, ...)
	if type(f) == "function" or type(f) == "thread" then
		local st = { run(f, ...) }
		if over then
			stop()
			error("LIMIT", 0)
		end
		if st[1] == "err" then
			happen(name .. " error " .. ser(st[3], 0))
		end
		return st[2]
	end
	return proxy(name .. "()@" .. epoch)
end
R.task = setmetatable({
	spawn = function(f, ...)
		happen("task.spawn(" .. list(f, ...) .. ")")
		return start("task.spawn", f, ...)
	end,
	defer = function(f, ...)
		happen("task.defer(" .. list(f, ...) .. ")")
		if type(f) == "function" then
			queue(f, ...)
		end
		return proxy("task.defer()@" .. epoch)
	end,
	delay = function(t, f, ...)
		happen("task.delay(" .. list(t, f, ...) .. ")")
		if type(f) == "function" then
			queue(f, ...)
		end
		return proxy("task.delay()@" .. epoch)
	end,
	wait = function(...)
		happen("task.wait(" .. list(...) .. ")")
		return 0.25
	end,
}, {
	__index = function(_, k)
		return proxy("task." .. tostring(k), true)
	end,
})
R.spawn, R.delay, R.wait = R.task.spawn, R.task.delay, R.task.wait
local function clock(name, step)
	return function(...)
		happen(name .. "(" .. list(...) .. ")")
		return epoch * step
	end
end
R.tick, R.time, R.elapsedTime = clock("tick", 0.5), clock("time", 0.5), clock("elapsedTime", 0.5)
R.os = {
	time = clock("os.time", 1),
	clock = clock("os.clock", 0.25),
	date = function(...)
		return (call("os.date", "date", ...))
	end,
	difftime = function(a, b)
		return (num(a) or 0) - (num(b) or 0)
	end,
}
R.debug = setmetatable({
	traceback = function()
		return "traceback"
	end,
	info = function(...)
		local what = if type((...)) == "thread" then (select(3, ...)) else (select(2, ...))
		local out, n = {}, 0
		for c in string.gmatch(type(what) == "string" and what or "", ".") do
			n += 1
			out[n] = if c == "l" then 1 elseif c == "a" then 0 elseif c == "f" then R.print else c
			if c == "a" then
				n += 1
				out[n] = false
			end
		end
		return unpack(out, 1, n)
	end,
}, {
	__index = function(_, k)
		return proxy("debug." .. tostring(k), true)
	end,
})
R.getfenv = function()
	return env
end
R.setfenv = function(f)
	return f
end

C.setup(meta, function(name, p, ...)
	if STORE[p] and STORE[p][name] then
		local f = STORE[p][name]
		if f ~= NIL then
			return f(p, ...)
		end
	end
	return call(PATH[p] .. ":" .. name, name, p, ...)
end, function(v, k)
	if k == "Magnitude" then
		return vector.magnitude(v)
	elseif k == "Unit" then
		return vector.normalize(v)
	elseif k == "X" or k == "x" then
		return v.x
	elseif k == "Y" or k == "y" then
		return v.y
	elseif k == "Z" or k == "z" then
		return v.z
	end
	return proxy("vec(" .. ser(v, 0) .. ")." .. tostring(k))
end, lib.string)

setmetatable(env, {
	__index = function(_, k)
		local v = R[k]
		if v == nil then
			v = proxy(k, true)
			R[k] = v
		end
		return v
	end,
	__newindex = function(t, k, v)
		happen("global " .. k .. " = " .. ser(v, 0))
		rawset(t, k, v)
	end,
})

local seen = {}
local function explore(v, label, depth, owner)
	local t = type(v)
	if t == "function" then
		if owner and SEED % 2 == 1 then
			Q[#Q + 1] = { v, -1, owner, label }
		else
			Q[#Q + 1] = { v, 0, nil, label }
		end
	elseif t == "table" and not seen[v] and depth < 5 then
		seen[v] = true
		local ks = keys(v)
		for i = 1, #ks do
			if i > 400 then
				break
			end
			local k = ks[i]
			explore(rawget(v, k), label .. "." .. (type(k) == "string" and k or ser(k, 2)), depth + 1, v)
		end
		explore(getmetatable(v), label .. "!meta", depth + 1)
	end
end

local tasks = 0
local function perform(label, f, n, a, ...)
	tasks += 1
	over, count = false, 0
	C.deadline()
	event("TASK " .. tasks .. " " .. label)
	local out
	if n and n > 0 then
		out = { run(f, a, ...) }
	elseif n then
		local args = {}
		for i = 1, 6 do
			args[i] = value("t" .. tasks .. ".a" .. i, "", false)
		end
		if n == -1 then
			args[1] = a
		end
		out = { run(f, unpack(args, 1, 6)) }
	else
		out = { run(f) }
	end
	for i = 1, 3 do
		if out[1] ~= "yield" or over then
			break
		end
		event("YIELD " .. list(unpack(out, 3, table.maxn(out))))
		epoch += 1
		out = { run(out[2], value("resume" .. epoch, "")) }
	end
	over = false
	event(out[1] .. " " .. list(unpack(out, 3, table.maxn(out))))
	epoch += 1
	return out
end

return env, function(chunk)
	local out = perform("main", chunk)
	local at = 1
	local function drain()
		while at <= #Q and tasks < TASKS and total < TOTAL do
			local q = Q[at]
			at += 1
			if q[2] <= 0 then
				perform(q[4] or "callback", q[1], q[2], q[3])
			else
				perform("callback", q[1], q[2], unpack(q, 3, 2 + q[2]))
			end
		end
	end
	drain()
	for i = 3, table.maxn(out) do
		explore(out[i], "ret", 0)
	end
	local ks = keys(env)
	for i = 1, #ks do
		explore(rawget(env, ks[i]), "G." .. tostring(ks[i]), 0)
	end
	TASKS += 120
	drain()
end
