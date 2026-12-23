local function store(first, second, invoke)
	local target = first
	local function change() target = second; return 9 end
	local function inner()
		local saved = target
		saved.field = invoke(change)
	end
	inner()
	return first.field, second.field
end
local function level(before, after, invoke)
	local value = before
	local function change() value = after; return 15 end
	local function inner()
		local saved = value
		if saved < invoke(change) then return "below" end
		return "above"
	end
	return inner()
end
local function invoke(callback) return callback() end
print(store({}, {}, invoke))
print(level(10, 20, invoke))
