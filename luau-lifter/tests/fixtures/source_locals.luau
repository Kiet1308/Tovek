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

function M.printed(expr, opts)
	local result = M.trivia(expr.leading, opts)
	if expr.style == "single" then
		result ..= M.quoted(expr.text)
	elseif expr.style == "double" then
		result ..= M.doubled(expr.text)
	else
		return M.exhausted(expr.style)
	end
	result ..= M.trivia(expr.trailing, opts)
	return result
end

function M.hover(host, delta)
	local value = host:getValue()
	if host.hovering then
		value += delta
	else
		value -= delta
	end
	value = math.clamp(value, 0, 1)
	if value ~= host:getValue() then
		host.setFill(value)
	end
end

function M.stepped(session, env)
	local state, outcome = M.start(session, env)
	while outcome == nil do
		M.report(state)
		state, outcome = M.step(state, env)
	end
	return outcome
end

function M.reused(first, second)
	local x = first()
	local z = first()
	second(x, z)
	local y = z.k + 1
	second(y, y)
	local w = z.k + 2
	second(w, w)
	return y
end

local function isNull(v, null)
	return v == nil or (null ~= nil and v == null)
end

function M.unset(x, y)
	if isNull(x, y) then
		M.use(x)
	end
	return not isNull(x, y.z)
end

function M.operands(v, w)
	local x = v or w == nil and M.find(w)
	M.use(x, x)
	return v ~= w and M.find(v)
end

function M.stored(v, w)
	local x = true
	if v == nil then
		x = v == w
	end
	M.use(x, x)
end

function M.tested(v, w)
	local known = v ~= nil and M.find(v)
	if known then
		M.use(w)
	end
end

function M.chosen(left, right)
	return if left.major ~= right.major
		then left.major <= right.major
		elseif left.minor ~= right.minor then left.minor <= right.minor
		else M.compare(left, right)
end

function M.result(left, right)
	local r
	if left.major ~= right.major then
		r = M.compare(left.major)
	else
		r = M.compare(left, right)
	end
	return r
end

function M.lines(str)
	local length = 0
	local last = 1
	while true do
		local start, finish = string.find(str, "x", last)
		if not (start and finish) then
			break
		end
		if finish - start > length then
			length = finish - start
		end
		last = finish + 1
	end
	return length
end

function M.isa(node, name)
	return (node.p and name == "M") or (not node.p and name == "F")
end

local function describe(config)
	local text = ""
	text ..= config.name
	if config.lower then
		text = string.lower(text)
	end
	return text
end

function M.readme(config)
	return "# " .. describe(config)
end

return M
