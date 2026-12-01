local Remote = require(script.Remote)
local M = {}

function M.players(service)
	local players = service:GetPlayers()

	if #players == 0 then
		return
	end
	Remote.fire(players[1])
end

function M.tween(service, part)
	local tween = service:Create(part, { Size = part.Size })
	tween:Play()
	service:Create(part, { Color = part.Color }):Play()
end

function M.apply(self, value)
	if not self:Has() then
		M.set(self, value)
		return
	end

	self.value = value
	self.open()
end

function M.choose(self, value)
	if self:Has() then
		M.set(self, value)
	else
		self.value = value
		self.open()
	end
end

function M.known(value)
	if not M.has(value) then
		return false
	end
	return true
end

function M.chained(x, y)
	if x then
		return y.a
	elseif y then
		return y.b
	end
	return nil
end

function M.separate(x, y)
	if x == 1 then
		return y.a
	end

	if x == 2 then
		return y.b
	end
	return nil
end

function M.default(host, name)
	if name == nil then
		name = "Button"
	end
	return M.find(host, name)
end

function M.optional(entry, key)
	local result = entry
	if result ~= nil then
		result = result[key]
	end
	return result
end

function M.either(a, b)
	return if a == b then true else nil
end

local function waitForTitle(host, text)
	return M.waitFor(host, "Title", function(label)
		return label.Text == text
	end, `Timed out waiting for "{text}"`)
end

function M.nested(mount)
	mount(function(mounted)
		waitForTitle(mounted.host, "East")
		M.check(tostring(mounted.host))
	end)
end

local function encode(value)
	local result = M.stringify(value)
	if result == "[]" then
		result = "{}"
	end
	return result
end

function M.log(entry)
	M.yield("Intl " .. encode(entry.context))
	return entry.props.children
end

return M
