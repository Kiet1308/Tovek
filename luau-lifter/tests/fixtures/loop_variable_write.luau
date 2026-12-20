local t = ...
local best

for _, lane in ipairs(t) do
	local n = lane.a
	if n then
		if best then
			if n >= best.a then
				lane = best
			end
		end
	else
		lane = best
	end
	best = lane
end

return best
