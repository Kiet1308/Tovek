local passed = 0
local function test(name, body)
	local ok, err = pcall(body)
	if ok then
		passed += 1
	else
		print(`FAIL {name}: {err}`)
	end
end

local function connect(host, port, secure)
	return host.open(host, port or 8080, secure and "tls" or "plain")
end

local function store(value)
	passed = value and tonumber(value)
	return value
end

local function near(a, b, epsilon)
	return math.abs(a - b) < (epsilon or 1e-4)
end

local function recorder()
	local calls = {}
	return calls, function(...)
		table.insert(calls, (...))
	end
end

local function tag(kind)
	return { kind = kind, list = {}, owner = passed }
end

return function(host)
	test("adds", function()
		print(near(host.x, 2))
	end)
	test("100%", function()
		print(near(host.y, 2, 0.5))
	end)
	local a = connect(host)
	local b = connect(host, 443, true)
	local c = store("7")
	local calls, record = recorder()
	record(a, b, c)
	print(#calls, host.use(tag("a"), tag("b")))
end
