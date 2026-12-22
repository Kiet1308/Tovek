local text = b
if ready then
	if quiet then
		local function append()
			text ..= "x"
		end
	else
		for index = 1, math.min(#text, 4) do
			text ..= piece
		end
	end
	for index = 1, 2 do
	end
end
report(text)
