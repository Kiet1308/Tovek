local record = ...
local function body(input)
	local cell = input
	local function bump()
		cell += 1
		return cell
	end
	local function multi(count)
		record("multi", count)
		return table.unpack({ cell, 2, 3 }, 1, count)
	end
	record(bump)
	local t = { [true] = cell, k = nil, -3, (multi(3)) }
	record(t)
end
return body
