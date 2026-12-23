-- Without -O2 Luau copies nothing: what `read` does is written out again, twice, and the
-- calls of other small functions are still there. With a call the functions `nested`
-- gives would be one object.
-- luau-compile --binary -O1 -g0
local selected = nil
local function read()
	return selected and selected.id or "missing"
end
local function nested()
	return function()
		return selected and selected.id or "missing"
	end
end
local function set(v)
	selected = v
end
local a, b = nested(), nested()
set({ id = "x" })
set(selected)
print(a == b, a(), b(), selected and selected.id or "missing", read)
