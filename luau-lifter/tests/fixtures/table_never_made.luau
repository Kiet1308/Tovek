-- The table in the middle is never made: `nil and ..`.
local function build(key)
	return { [key] = 1, { log(key) and nil and { 1, 2 } or { 3 }, nil } }
end
print(#build("a")[1], build("a").a)
