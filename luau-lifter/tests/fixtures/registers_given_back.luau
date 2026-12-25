-- The newest Luau gives the register of a variable away behind its last use: `side`
-- gets that of `first`, below `at`, and says nothing of the registers above it.
-- `lorry` gets that of `places` and is another variable, made of `first` on the line
-- above it. `road` gets that of `wheel`, which was no operand of its test all the
-- same. `luau-compile --binary -O2 -g1`, of 0.751.
return function(make)
	local first = make(1)
	local at = first.at * first.wide
	make(at, at)
	local side = make(2)
	at += 1
	make(side, at)
	local places = make(3)
	make(places, places)
	local first = places[1]
	local lorry = make[first]
	make(lorry, lorry)
	local wheel = make.Wheel
	if wheel then
	end
	local road = make(4)
	make(road, road)
	return at
end
