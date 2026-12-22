local text = first
if ready then
	for index = 1, math.min(#text, 4) do
		text ..= piece
	end
	text = second
	for index = 4, 0, -1 do
		callbacks[index] = function()
			return text
		end
	end
end
report(text)

local limit = start
local total = 3
if ready then
	for key in { total } do
		report(limit)
		for index = 1, 3 do
			callbacks[index] = function()
				total += step
			end
			total -= 1
		end
	end
	limit = false
end
local function current()
	return limit
end
report(current)
