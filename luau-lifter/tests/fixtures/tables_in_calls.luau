local kinds = require(script.Kinds)
local impl = kinds.named("Impl")
local meta = { __index = kinds }
local module = {}

function module.create(value)
	local object = { value = value }
	function object.get()
		return object.value
	end
	return setmetatable({
		[kinds] = kinds.Binding,
		[impl] = object,
	}, meta), object.get
end

function module.mount(value)
	return render({
		[kinds] = { name = "a", size = kinds.measure(value) },
		[1] = value,
	}, meta)
end

return module
