local Players = game:GetService("Players")
local UserInputService = game:GetService("UserInputService")
local load = require(game.ReplicatedStorage.Fsys).load
local Maid = load("Maid")
local Promise = load("package:Promise")
local Util = {}

-- A utility of the table: a call passes it something that is no `Util`.
function Util.heal(target, amount)
	target.Health = amount
	warn(target, amount)
end

local function isDecal(decal)
	return decal:IsA("Decal")
end
local function check(thing)
	return isDecal(thing)
end

local function onInput(input, processed)
	if processed then
		return
	end
	print(input.KeyCode)
end

local function blend(a, b, t)
	return a.Value:Lerp(b.Value, t)
end

local function describe(model, origin, target)
	local sounds = {}
	for _, d in model:GetDescendants() do
		table.insert(sounds, d)
	end
	local between = origin.Position - target.Position
	local placed = origin.CFrame * CFrame.new(0, 5, 0)
	local solid = model:IsA("BasePart")
	local label = string.format("%d sounds", #sounds)
	local words = string.split(label, " ")
	print(between, placed, solid, label, words)
	print(between, placed, solid, label, words)
	return sounds
end

local humanoid = Players.LocalPlayer.Character:WaitForChild("Humanoid")
Util.heal(humanoid, 100)
UserInputService.InputBegan:Connect(onInput)
print(check(...), blend(...), describe(...), Maid, Promise)
return Util
