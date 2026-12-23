local function fill(count, list)
	repeat
		count %= if wide then list else Limit
	until true
	return count, list
end
print(fill(5, 3))
