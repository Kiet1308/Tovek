local count = Next()
repeat
	if #{ a = Next() } == count then
		break
	end
	Next()
until count >= 3
