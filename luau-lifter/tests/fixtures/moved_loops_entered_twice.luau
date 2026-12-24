-- In the bytecode each run that stands in front of a loop and at its end is there
-- once: in front there is a jump to the other one.
local function drain(queue, first, count)
	if first then
		queue.size -= 1
		report("taken", queue.size)
	end
	while queue.size > count do
		report("next", queue.first)
		queue.size -= 1
		report("taken", queue.size)
	end
	return queue
end

local function rows(list, wide)
	for i = 1, #list do
		local column = 0
		if wide then
			for j = 1, 3 do report(i, j) end
			column += 3
		end
		while column < list[i] do
			if ready(column) then break end
			for j = 1, 3 do report(i, j) end
			column += 3
		end
		report("row", column)
	end
end

return drain, rows
