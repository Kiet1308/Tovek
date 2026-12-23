local count = 0
repeat
	count += 1
	if count == skipped then
		continue
	end
	local ok, message = pcall(attempt, count)
	print((function()
		ok = not ok
		return message
	end)())
	if ok then
		continue
	end
	print("again")
until count >= 3
print(count)
