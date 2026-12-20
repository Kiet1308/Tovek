local function stored(before, after, invoke)
	local key = before
	local result = {}
	local function change() key = after; return 9 end
	local function inner()
		local saved = key
		result[saved] = invoke(change)
	end
	inner()
	return result.before, result.after
end
local function invoke(callback) return callback() end
print(stored("before", "after", invoke))
