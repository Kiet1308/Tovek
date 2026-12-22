-- `bind` calls `reset`, which stores in both variables that closures share.
-- Copied into the function, both stand in its registers, and the closure
-- behind the copy takes them.
return function(player, spawn)
	local connection
	local count = 0

	local function reset()
		count += 1
		if connection then
			connection:Disconnect()
			connection = nil
		end
	end

	local function bind(instance)
		reset()
		if not instance then
			return
		end
		local mine = count
		spawn(function()
			if mine == count then
				connection = instance.Died:Connect(print)
			end
		end)
	end

	bind(player.Character)
	player.Added:Connect(bind)
	player.Left:Connect(function()
		print(count, connection)
	end)
end
