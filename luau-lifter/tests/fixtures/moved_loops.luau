local function rounds(items, wanted)
	while items do
		repeat
			if wanted > 20 then
				return wanted + 1
			end
			wanted += step()
		until done()
	end
	return 0
end
local function once(limit)
	repeat
		for _ = 1, limit do
			return items.first
		end
	until ready()
	return limit
end
local function near(value, goal)
	for turn = 1, 3 do
		local found = false
		local left = value
		while left > 0 do
			left -= 1
			if left == goal then
				found = true
				break
			end
		end
		print(turn, found)
	end
end
print(rounds, once, near)
