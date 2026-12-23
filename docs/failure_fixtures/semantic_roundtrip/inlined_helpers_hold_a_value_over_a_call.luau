-- A helper Luau copies into its caller holds a variable of the caller in a local
-- of its own while a call stores into it. Read late, the copy would see the new value.
local function run(name, make)
	print(name, pcall(make, 10, 20, function(callback) return callback() end))
end
run("receiver", function(before, after, invoke)
	local first, second = {}, {}
	local target = first
	local function change() target = second; return 9 end
	local function inner() local saved = target; saved.field = invoke(change) end
	inner()
	return first.field, second.field
end)
run("index", function(before, after, invoke)
	local first, second = { x = 1 }, { x = 2 }
	local target = first
	local function change() target = second; return "x" end
	local function inner() local saved = target; return saved[invoke(change)] end
	return inner()
end)
run("add", function(before, after, invoke)
	local value = before
	local function change() value = after; return 2 end
	local function inner() local saved = value; return saved + invoke(change) end
	return inner()
end)
run("equal", function(before, after, invoke)
	local value = before
	local function change() value = after; return 20 end
	local function inner() local saved = value; return saved == invoke(change) end
	return inner()
end)
run("less", function(before, after, invoke)
	local value = before
	local function change() value = after; return 15 end
	local function inner() local saved = value; if saved < invoke(change) then return 1 end return 2 end
	return inner()
end)
run("and", function(before, after, invoke)
	local value = before
	local function change() value = after; return 15 end
	local function inner() local saved = value; return { saved, invoke(change), saved } end
	return inner()[1], inner()[3]
end)
run("both", function(before, after, invoke)
	local first, second = {}, {}
	local target, key = first, before
	local function change() target = second; key = after; return 9 end
	local function inner() local t, k = target, key; t[k] = invoke(change) end
	inner()
	return first[10], first[20], second[10], second[20]
end)
run("compound", function(before, after, invoke)
	local value = before
	local function change() value = after; return 15 end
	local function inner() local saved = value; saved += invoke(change); return saved end
	return inner()
end)
run("method", function(before, after, invoke)
	local function name(self, x) return self.n, x end
	local first, second = { n = 1, name = name }, { n = 2, name = name }
	local target = first
	local function change() target = second; return 9 end
	local function inner() local saved = target; return saved:name(invoke(change)) end
	return inner()
end)
run("concat", function(before, after, invoke)
	local value = before
	local function change() value = after; return 15 end
	local function inner() local saved = value; return saved .. invoke(change) end
	return inner()
end)
