-- One branch leaves the function, so the other one's store reaches everything
-- below. The variable is declared above both all the same.
local module = {}

function module.watch(signal, act)
	local connection
	if signal.ready == nil then
		connection = signal:Once(act)
	else
		return act()
	end
	task.delay(15, function()
		if connection then
			connection:Disconnect()
			connection = nil
		end
	end)
end

function module.close(shop, update)
	local first
	if shop.ready then
		shop:set(0)
		return
	else
		first = shop:observe("Active")
	end
	local second = update(shop)
	return function()
		if first then
			first:Disconnect()
		end
		second:Disconnect()
	end
end

return module
