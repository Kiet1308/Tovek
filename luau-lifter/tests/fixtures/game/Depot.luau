local Depot = {}

local current

local function watch(maid)
	maid:GiveTask(Depot.changed:Connect(function()
		if current == maid then
			Depot.refresh()
		end
	end))
end

function Depot.open(maid)
	current = maid
	watch(maid)
	maid:FireServer("Init")
	task.delay(4, function()
		if current == maid and not maid.Completed then
			maid:FireServer("Init")
		end
	end)
end

function Depot.close(p)
	if current == p then
		current = nil
	end
end

function Depot.warm(turret)
	turret:Overheat(0.1)
end

return Depot
