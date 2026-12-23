function turn(from, to)
	for _ = 1, 1 do
		local function both()
			return to + from
		end
		return (tostring(both()))
	end
	to, from = from, to
	local last = from
	to, last, from = last, from, to
	print(from, to, last)
	from, to = from - 0, from
	to = 10 + last - last // last
end
