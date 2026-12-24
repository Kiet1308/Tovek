-- The blocks of the bytecode lie in another order. What leaves both loops at once
-- reads the variable of the inner one, so it is no way on behind that.
repeat
	for i = 1, math.min(4, total - low) do
		if wrap then
			total %= size
		elseif total >= size then
			continue
		end
		report(i % size >= i)
		return low + size
	end
until turns >= 1 or not (total <= low)
