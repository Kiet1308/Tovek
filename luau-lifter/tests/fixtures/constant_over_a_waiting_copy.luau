do
	local limit = 10
	local state = if (if 0 then 0 else 0) then 0 / 0 else 0 or nil
	out("start", item, owner)
	out("math", math.clamp(string.len("ab") - 2 ^ 53, -4, 4), "%d%%")
	state, limit = if not nil then "ready" else shop.name and "open" or 0, 1e300
	local tries = 0
	while tries < 1 and (false and (true and state or 0) or not nil) do
		tries += 1
		for step = 1, -1, -1 do
			local unused
			local check = function()
				shop.name = type((if true then false else state) or false) == "nil"
			end
		end
	end
	out("end", tries, state, shop, item, limit, owner)
end
