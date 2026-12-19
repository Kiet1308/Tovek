-- Nothing the loops change is a local: the `repeat`'s header holds nothing.
repeat while true do
	if S.high < 5 then
		for i = 1, S.pending do end
	elseif S.low >= 5 then
	else
		break
	end
	S.low = S.low * 2
end until not D
