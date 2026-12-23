local count = Next()
repeat
	if { a = Next() } then
		break
	end
	Next()
until count >= 3
