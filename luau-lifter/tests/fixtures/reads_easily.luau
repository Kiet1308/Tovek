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

return M
