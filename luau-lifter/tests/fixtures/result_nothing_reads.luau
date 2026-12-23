-- The second result of a copy is an argument of the next, and nothing reads the first.
-- luau-compile --binary -O2 -g0
local function ready(_, a, b)
	return Gamma.isReady(nil, b)
end
ready(1, ready(Cell, nil, false))
