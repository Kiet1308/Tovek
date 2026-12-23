-- What only the code itself can tell: no lines, no names.
local function clamp(value, low, high)
	if value < low then
		return low
	elseif value > high then
		return high
	end
	return value
end

local Account = {}
Account.__index = Account

function Account.new(owner, rate)
	return setmetatable({ owner = owner, rate = clamp(rate, 0, 0.2) }, Account)
end

function Account.__tostring(self)
	return self.owner .. ": " .. clamp(self.balance, 0, self.most)
end

local Savings = setmetatable({}, { __index = Account })
Savings.__index = Savings

function Savings.new(owner, rate)
	return setmetatable(Account.new(owner, rate), Savings)
end

local function put(buf, at, value)
	buffer.writeu32(buf, at, bit32.byteswap(value))
end

local function digest(state, extra)
	local buf = buffer.create(32)
	for i = 1, 8 do
		put(buf, (i - 1) * 4, state[i])
	end
	for i = 0, 3 do
		extra[12 - i] = bit32.extract(state[9], i * 8, 8)
	end
	return buf
end

return { Account = Account, Savings = Savings, digest = digest }
