local M = {}

function M.alphabet(byte)
	local list = {}
	for i = 97, 122 do
		table.insert(list, byte(i))
	end

	for i = 48, 57 do
		table.insert(list, byte(i))
	end

	table.insert(list, byte(43))
	return list
end

function M.turned(sides, buf, elapsed)
	local turn = 0
	for i = 1, 40 do
		turn += sides.left(i)
		turn += sides.right(i + 17)
		turn -= elapsed
	end
	local hash = 0
	for i = 0, buffer.len(buf) - 1 do
		hash = bit32.bxor(hash, buffer.readu8(buf, i))
		hash = hash * 16777619 % 4294967296
	end
	return turn, hash
end

function M.paid(list, paid)
	for _, item in list do
		if item.price <= 0 then continue end
		paid(item)
	end
	for _, item in list do
		if item:IsA("Tool") then
			if item.price <= 0 then continue end
			paid(item)
		end
	end
end

function M.mixed(mix, spread, list)
	local high, low = 1, 2
	for i = 1, #list do
		high, low = mix(high, low, list[i])
		high, low = spread(high, low, 7)
	end
	high, low = mix(high, low, 3)
	high, low = spread(low, high, high)
	high, low = mix(high, low, high)
	return high + low
end

function M.shared(run, near, far)
	local function both()
		return near, far
	end
	if run(both) then
		near, far = far, near
	else
		near, far = far, run(near)
	end
	return both
end

M.kinds = {
	first = { invoke = function(self, item) return { "first-" .. tostring(item.name), item.price, self.count } end },
	second = { count = 1 },
}

function M.nearest(list, from, limit, rules)
	local best, nearest = nil, math.huge
	for _, part in list do
		local distance = (part.Position - from).Magnitude
		if distance >= rules.near and distance < nearest then
			best, nearest = part, distance
		end
	end
	local age = rules.now() - rules.start
	if age > rules.MaxAge or rules.now() - age >= limit then
		return nil
	end
	local function pair(name, first, second)
		if name ~= "" then
			rules[name] = { first, second }
		end
	end
	pair("near", rules.pair(from))
	pair("far", rules.pair(limit))
	table.sort(list, function(a, b)
		local one, other = rules.weight(a), rules.weight(b)
		return one > other
	end)
	return best
end

function M.shown(label, state)
	label.BackgroundTransparency = if state:GetAttribute("Highlight") then state:GetAttribute("Shade") else 1
end

function M.region(regions, at)
	for _, region in regions do
		if region.base <= at and at < region.base + region.size then
			return region
		end
	end
	return if at < regions[1].base or regions[#regions].base <= at then nil else regions[1]
end

local floor = math.floor

function M.cell(regions, at)
	regions.open = not (at == regions.start)
	return M.region(regions, floor(at / 4))
end

return M
