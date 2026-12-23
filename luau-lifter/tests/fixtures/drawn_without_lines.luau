local function handler(x)
	local count = 0
	repeat
		count += 1
		x = if x then Object else {}
	until count >= 3
	Zeta(x)
end
return handler
