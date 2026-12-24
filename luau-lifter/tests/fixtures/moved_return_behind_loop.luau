-- The `return` in the loop was moved behind it: nothing falls into it there.
-- Compiled with `--binary -O1 -g0`, and one block moved.
return function(start)
	for i = start, 3 do
		if i == 2 then
			return i
		end
		report(i)
	end
end
