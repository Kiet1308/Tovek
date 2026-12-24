local Heat = {}
local perFuel = { ember = 0.5, coal = 0.8 }

function Heat.share(height, fuel)
	if perFuel[fuel] == nil then return 0 end
	return height * perFuel[fuel]
end

function Heat.blend(turret)
	turret:Overheat(0.2)
	return turret
end

return Heat
