local function drain(pop, finished)
	local seen = {}
	while true do
		local item = pop()
		if not item then
			continue
		end
		table.insert(seen, item)
		if finished() then
			break
		end
	end
	return seen
end

return drain
