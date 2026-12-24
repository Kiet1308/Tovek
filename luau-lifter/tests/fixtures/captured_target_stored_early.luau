-- Luau stores a captured local of `a, b = b, f()` before it calls, and here the source
-- does not. Compiled with `--binary -O1 -g0`.
local function run(first)
	for _, item in items(3) do
		local function twice(_)
			return first + first
		end
		for i = 1, 4 do
			i -= twice(item)
			first, item, i = item, i, first
		end
	end
	return first
end
-- A swap where nothing runs in between keeps its one statement, and its function the
-- names it has.
local function turn(a, b, c)
	local function show()
		print(a, b, c)
	end
	a, b, c = b, c, a
	show()
	b, a = a, b
	return show
end
return run, turn
