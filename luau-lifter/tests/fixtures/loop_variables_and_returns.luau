local M = {}
function M.renewed(list, keep)
	for i, value in list do
		if not value then
			value = keep[i]
		end
		print(value)
	end
end
function M.awaited(list, pending)
	for _, value in ipairs(list) do
		if pending(value) then
			local ok
			ok, value = value:await()
			if not ok then
				return value
			end
		end
		print(value)
	end
end
function M.shared(list)
	for i, value in list do
		value = value or i
		list[i] = function()
			return value
		end
	end
end
function M.chosen(kind, data)
	local texture
	if kind == 1 then
		texture = data.a
	elseif kind == 2 then
		texture = data.b
	elseif kind == 3 then
		texture = data.c
	end
	return texture
end
function M.connected(signal, callback)
	local connection
	connection = signal:Connect(function()
		connection:Disconnect()
		callback()
	end)
	return connection
end
function M.tested(player)
	return player.name and { name = player.name } or nil
end
function M.updated(list, key, update, default)
	local copy = table.clone(list)
	if copy[key] then
		if update then
			copy[key] = update(copy[key])
		end
		return copy
	elseif type(default) == "function" then
		copy[key] = default(key)
	end
	return copy
end
function M.lines(is, entry, force, value)
	if is(entry.source, value)
		or (not force
			and entry.written == value) then
		return
	end
	entry.written = value
end
function M.unread(ray, list)
	pcall(ray, list)
	local ok, message = pcall(ray)
	local part, position, normal = ray(list)
	local spare = ray(1)
	local corner = Vector3.new(1, list.x, 3)
	print(ok, part)
end
return M
