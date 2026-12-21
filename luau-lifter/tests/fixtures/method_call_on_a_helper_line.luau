-- The helper, the call of it and a method call share one line, so the line
-- says nothing about which instruction is whose: the call that ends the
-- method call does what `make(first, second)` does, and is no copy of it.
local function build(key, value)
	return {
		key = key,
		value = value,
		parent = nil,
		enabled = false,
		weight = 0,
		origin = point(0, 0),
	}
end
local function computed(key, value, callback)
	local function apply(make, first, second) return make(first, second) end; local node = apply(build, key, value); signal.Touched:Connect(function(hit)
	end)
end
