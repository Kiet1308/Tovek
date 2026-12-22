local function first(list, ready, spare)
	if ready then
		if spare then
			list.used = true
		end
		for _, item in list do
			item:use()
			return
		end
		return
	elseif spare then
		for _, item in spare do
			item:drop()
			return
		end
		return
	end
end

return first
