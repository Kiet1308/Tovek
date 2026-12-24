-- The first value of the copy is a parameter, which nothing reads where the turns
-- of the loop meet. Bytecode version 9, -O2 -g1.
local function run(a, b, flag)
	local function get()
		return a, b, flag
	end
	while true do
		flag = get() == 3
	end
end

return run
