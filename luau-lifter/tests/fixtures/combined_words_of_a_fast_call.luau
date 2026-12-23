local function make(x, y)
	return vector.create(x, y, 0)
end
local function point(x)
	return make(x)
end
local function run(x)
	return function()
		point(x)
	end
end
print(pcall(run(1)))
