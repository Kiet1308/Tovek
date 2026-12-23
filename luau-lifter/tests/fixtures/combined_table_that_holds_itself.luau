local function run(list)
	local function wrap(_)
		return { list }
	end
	value, list = next(), wrap({ list })
	print(list)
end
run(1)
