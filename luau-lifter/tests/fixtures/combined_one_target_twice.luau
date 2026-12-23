local function shift(first, second, third)
	second, third = third, first
	second, first, first = 1, (third % first), second
	local kept, more = third, 5
	third, second = (5 + first), more
	third = kept
	return first, third, second
end
print(shift(3, 2, 1))
