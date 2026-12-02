local function describe(name)
	print(name .. " is a " .. "long text")
	print("a" .. "b")
end

local function show(m, x)
	local out = ""
	out ..= (m .. "\n\t")
	local i = 1
	while x[i] do
		out ..= x[i]
		i += 1
	end
	print(out)
end

describe("x")
show("original", { 1, 2 })
show("sorted", { 2, 1 })
