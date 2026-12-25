-- The newest Luau gives the register of a variable away behind its last use: `side`
-- gets that of `first`, below `at`, and says nothing of the registers above it.
-- `luau-compile --binary -O2 -g1`, of 0.751.
return function(make)
	local first = make(1)
	local at = first.at * first.wide
	make(at, at)
	local side = make(2)
	at += 1
	make(side, at)
	return at
end
