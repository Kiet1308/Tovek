-- Helpers with loops, inlined among a constructor's items.
local function names(list)
	local out = {}
	for _, item in list do
		table.insert(out, item .. "!")
	end
	return out
end

local function total(list)
	local sum = 0
	for i = 1, #list do
		if list[i] < 0 then
			break
		end
		sum += list[i]
	end
	return sum
end

local function check(value)
	if not value then
		error("no value")
	end
	return value
end

local function all(list, base)
	return { "type", base, table.unpack(names(list)) }
end

local function pair(a, b)
	local made = { total(a), math.max(total(b), 1) }
	return function()
		return made
	end
end

local function maybe(flag, value)
	local args
	if flag then
		args = { tostring(check(value)) }
	else
		args = {}
	end
	return args
end

print(table.concat(all({ "a", "b" }, "c"), ","))
print(table.concat(pair({ 1, 2, -1, 5 }, { -1 })(), ","))
print(#maybe(true, 1), #maybe(false, 1), pcall(maybe, true, nil))
