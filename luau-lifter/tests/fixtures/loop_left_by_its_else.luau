-- The way out of the loop is an arm of its last statement, and nothing sent the
-- test past it. Compiled with `--binary -O0 -g1`.
return function(turn, ready)
	while true do
		if turn <= 0 then
			ready(turn)
			turn = 1
		else
			break
		end
	end
end
