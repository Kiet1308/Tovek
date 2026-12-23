function turn(a, b)
	for _ = 1, 1 do
		local function both()
			return b + a
		end
		return (tostring(both()))
	end
	local c, last = a, b
	b, c, a = c, a, c - last * 9
	last, b = last, a - 6 * a + 5
	b, a, last = last + last + a, b, c
	last, b = a, last
	print(a, b, last)
	a, b = c, c + a * a
	return c
end
