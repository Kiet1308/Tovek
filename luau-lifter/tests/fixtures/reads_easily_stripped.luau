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

return { Account = Account, Savings = Savings }
