-- The value of the last argument is `false` whatever the tests give, and the
-- compiler keeps the tests: two of them as jumps whose two targets are one
-- place. The one on `index` chooses nothing, and its join is `index` itself.
for _, entry in { 1, 2 } do
	for index = 3, last do
		report("kept", 5, (first < second) and false or ((probe(entry) and index or "s") and not (0 / 0)), 7)
	end
end
do
	local total = base
	return total, function()
		total = base
	end
end
