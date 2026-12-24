-- The last item lies where the body has its own variables, and the step of the loop
-- calls over it. Compiled with `--binary -O0 -g2`.
for a, x in { 4, 5, 6 } do
	if a and false then
		do
			local k = (a == a)
		end
		x += x
		if x < x then
			x = 0 - x
			local function i()
				return x
			end
			for b = 1, 3 do
				for _ = 1, 3 do
					b, x = x, b
					if i(a) then
						break
					end
				end
			end
		end
	end
end
