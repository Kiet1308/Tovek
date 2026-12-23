-- The copy of `log` begins where a test of `level` would stand.
local function log(level, text)
	if level then
	end
	level = 1
end

-- A machine that ends in a state without an arm, and a test behind it that has
-- an answer and leads to one place.
local function wait(ready, stop)
	if ready() then
		local state = 1
		while true do
			if state == 3 then
			elseif state == 1 then
				state = 5
			end
		end
	end
	local known = 1
	known = true
	if stop then
	elseif known then
	end
end

return function(level)
	return function()
		report(1 and log(1, level))
	end, wait
end
