local RunService = game:GetService("RunService")
local track = script.Parent.Track
local shadow = script.Parent:FindFirstChild("Shadow")
local details = script.Parent:FindFirstChild("Details")

-- found flag
local function hasQuest(quests, name)
	local found = false
	for _, quest in ipairs(quests) do
		if quest.Name == name then
			found = true
			break
		end
	end
	if not found then
		print("missing", name)
	end
	return found
end

-- what a search found
local function findQuest(quests, name)
	local match
	for _, quest in ipairs(quests) do
		if quest.Name == name then
			match = quest
			break
		end
	end
	if match then
		print("found", match.Name)
	end
	return match
end

-- a function's own name stays its own
local function spawnStand(stand)
	local standClone = stand and stand:Clone()
	local function clone(instance)
		local copy = instance:Clone()
		copy.Parent = standClone
		return copy
	end
	return clone(stand.Base), clone(stand.Top)
end

-- flag from a field
local function toggle(show)
	local visible = false
	if shadow and shadow:IsA("TextLabel") then
		visible = shadow.Visible
	elseif details and details:IsA("TextLabel") then
		visible = details.Visible
	end
	show(not visible)
end

-- last value cache
local currentSpeed = 1
local function setSpeed(speed)
	if speed ~= currentSpeed then
		currentSpeed = speed
		track:AdjustSpeed(currentSpeed)
	end
end

-- event flag
local function play(sound, cleanup)
	local stopped = false
	sound.Stopped:Once(function()
		stopped = true
	end)
	task.delay(9, function()
		if stopped or not sound.IsPlaying then return end
		cleanup()
	end)
end

-- elapsed
local function loopFor(duration, step, done)
	local connection
	local start = time()
	local finished = false
	connection = RunService.Heartbeat:Connect(function(dt)
		local elapsed = time() - start
		if elapsed < duration then
			step(elapsed, dt, elapsed / duration)
		else
			if finished ~= true and done ~= nil then
				finished = true
				done()
			end
			if connection ~= nil then
				connection:Disconnect()
			end
		end
	end)
end

-- accumulators
local function sum(list)
	local total = 0
	local count = 0
	local text = ""
	for _, item in list do
		total += item.Value
		count += 1
		text ..= item.Name
	end
	return total, count, text
end

-- timer accumulating dt
local timer = 0
RunService.Heartbeat:Connect(function(dt)
	timer += dt
	if timer > 1 then
		timer = 0
		print("tick")
	end
end)

-- getter cache
local cachedRank
local function getRank(player)
	if cachedRank then
		return cachedRank
	end
	local ok, rank = pcall(player.GetRankInGroup, player, 1)
	if ok then
		cachedRank = rank
	end
	return cachedRank or 0
end

-- builder
local function getSortedTiers(rewards)
	local tiers = {}
	for order, reward in rewards do
		table.insert(tiers, { Order = order, Data = reward })
	end
	table.sort(tiers, function(a, b)
		return a.Order < b.Order
	end)
	return tiers
end

-- tuple results
local function tuples(cframe, color, camera, part, text)
	local x, y, z = cframe:ToOrientation()
	local h, s, v = color:ToHSV()
	local point, onScreen = camera:WorldToViewportPoint(part.Position)
	local boxCFrame, boxSize = part.Parent:GetBoundingBox()
	local first, last = string.find(text, "a")
	local replaced, replacements = string.gsub(text, "a", "b")
	local whole, fraction = math.modf(x)
	print(x, y, z, h, s, v, point, onScreen, boxCFrame, boxSize, first, last, replaced, replacements, whole, fraction)
end

return { hasQuest, findQuest, spawnStand, toggle, setSpeed, play, loopFor, sum, getRank, getSortedTiers, tuples }
