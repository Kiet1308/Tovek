local ReplicatedStorage = game:GetService("ReplicatedStorage")
local Require = require(ReplicatedStorage:WaitForChild("RequireProxy")).CreateRequire(script)

-- A loader the script made of its own names what it loads, as require does.
local Packs = Require(ReplicatedStorage.Shared.Packs)
local DeepCopy = Require(ReplicatedStorage.Shared.DeepCopy)
local Utils = Require("@game/ReplicatedStorage/Shared/ReplionUtils")

-- Asked for by the name "Data".
local replion = Packs.Client:WaitReplion("Data")

local function iconOf(attributes, level)
	-- A fallback for an entry looked up by a computed key names both.
	local icon = attributes.Icon
	for index = 1, level do
		icon = attributes["Icon" .. index] or attributes.Icon
	end
	return icon
end

local function cooldownOf(player, fast)
	-- One call names it: the literals it is stored otherwise name nothing.
	local cooldown = 2
	if replion:Get("Upgrades") < 1 then
		cooldown = Utils.getAbilityCooldown(player)
	elseif fast then
		cooldown = 0.5
	end
	return cooldown
end

local function partOf(model, fallback)
	-- A local nothing names could be anything: the head is no name for both.
	local part
	if model then
		part = model.Head
	else
		part = fallback
	end
	return part, part
end

local function progress(elapsed, duration, props, fill)
	-- Kept within bounds, a value is still what it was.
	local alpha = math.clamp(elapsed / duration, 0, 1)
	local partial = math.clamp(props.ShapePartial or 0, 0, 1)
	fill.Size = UDim2.fromScale(alpha, partial)
	return alpha, partial
end

local function trim(text, other, limit)
	-- Every write takes an element of one list.
	local parts = string.split(text, "\n")
	local others = string.split(other, "\n")
	local last = parts[#parts]
	local lastOther = others[#others]
	while last == lastOther and limit > 0 do
		limit -= 1
		table.remove(parts)
		table.remove(others)
		last = parts[#parts]
		lastOther = others[#others]
	end
	return last, lastOther
end

return { iconOf, cooldownOf, partOf, progress, trim }
