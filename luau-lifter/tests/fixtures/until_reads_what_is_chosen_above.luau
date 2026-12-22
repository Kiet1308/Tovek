local function drain(value, spare, source)
	repeat
		value = source.ready and (if spare then spare:take() else source:take()) or source.last
	until source.closed or spare == value
end

return drain
