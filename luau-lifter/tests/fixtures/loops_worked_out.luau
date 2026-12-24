-- Loops that Luau writes out, and what is no such loop. -O2.
local function sums(list, other)
	local total = 0
	for i = 1, 4 do total += list[i] * i end
	report(total, total)
	local dot = 0
	for i = 1, 3 do dot += list[i] * other[i] end
	return dot
end

local function rolls(random)
	local sum = 0
	for _ = 1, 4 do sum += random:NextNumber() end
	return sum
end

local function hash(text)
	local value = 7
	for i = 1, 5 do value = (value * 31 + string.byte(text, i)) % 65536 end
	return value
end

local function joined(list)
	local text = ""
	for i = 1, 3 do text ..= list[i] end
	report(text, text)
end

local function filtered(list, out)
	for i = 1, 3 do
		local entry = list[i]
		if entry > 1 then out[#out + 1] = entry * i end
	end
	return out
end

local function largest(list)
	local best = list[1]
	for i = 2, 4 do
		if list[i] > best then best = list[i] end
	end
	return best
end

-- Nobody starts these with 0, or the last value is still asked for.
local function written(list, x)
	report(x + list[1] + list[2] + list[3])
	local entry = list[1]
	if entry > 1 then report(entry) end
	entry = list[2]
	if entry > 1 then report(entry) end
	entry = list[3]
	if entry > 1 then report(entry) end
	return entry
end

return sums, rolls, hash, joined, filtered, largest, written
