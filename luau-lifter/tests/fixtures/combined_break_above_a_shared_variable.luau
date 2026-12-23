local count = 0
repeat
	count += 1
	if ready() then
		break
	end
	local left = 6
	watch(function()
		left -= 1
	end)
until count >= 3
