-- What scripts/grammar_fuzz.py found where Luau copies functions.
-- luau-compile --binary -O2 -g2
-- The table is in `state` before `Beta.Item` is looked up, and `show` has it.
local function make(unused)
	return { Beta.Item }
end
local function early(state)
	local function show()
		return state
	end
	state = make(Cell)
end
-- `ask` is nil by the time the same code runs in the handler.
local function again()
	local function ask()
		return game:Get(Beta.find("1"))
	end
	ask = nil
	return function(item)
		if item then
			ask()
		end
		c = game:Get(Beta.find("1"))
	end
end
-- No way leads to the list.
local function never()
	local n = 0
	while n < 1 and nil do
		n += 1
		print({ nil, n })
	end
	local function twice(a)
		return print(a, a.Size)
	end
	twice(n)
end
print(early, again, never)

-- Written out this is 0, -4, -8, and no -0.
for item = 1, 3 do
	Emit((1 - item) * 4, item)
end

-- And this is 0, -0, -0: not one number three times.
for item = 1, -3, -2 do
	Emit(0 / item)
end
