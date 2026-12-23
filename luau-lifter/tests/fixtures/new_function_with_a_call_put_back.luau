local selected = nil
local function read()
	return selected and selected.id or "missing"
end
local function nested()
	return function()
		return selected and selected.id or "missing"
	end
end
local count = 0
local function counted()
	return function()
		count += 1
		return selected and selected.id or "missing", count
	end
end
local function set(v) selected = v end
local function shared() return function() end end
local a, b = nested(), nested()
set({ id = "x" })
print(a == b, read(), a(), b(), counted()(), shared() == shared())
