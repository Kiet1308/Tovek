local function product(high, low, factor, other)
	local a = bit32.band(low, 0xFFFF)
	local b = bit32.rshift(low, 16)
	local c = bit32.band(high, 0xFFFF)
	local d = bit32.band(other, 0xFFFF)
	local e = bit32.rshift(factor, 16)
	local sum = b * d + a * e + c * d
	local rest = sum % 65536
	if SLOW then
		local _ = bit32.rshift(other, 16)
	end
	return rest + d, sum - rest
end

local function hash(value, seed)
	local high, low = product(0, value, 2654435761, 2246822535)
	return bit32.bxor(high, seed), bit32.bxor(low, seed)
end

-- The same, but nothing tells what `factor` was: many roots have the same whole part.
local function mix(high, low, factor, other)
	local a = bit32.band(low, 0xFFFF)
	local b = bit32.rshift(low, 16)
	local c = bit32.band(high, 0xFFFF)
	local d = bit32.band(other, 0xFFFF)
	local e = math.floor(math.sqrt(factor))
	local sum = b * d + a * e + c * d
	local rest = sum % 65536
	if SLOW then
		local _ = bit32.rshift(other, 16)
	end
	return rest + d, sum - rest
end

local function blend(value, seed)
	local high, low = mix(0, value, 2654435761, 2246822535)
	return bit32.bxor(high, seed), bit32.bxor(low, seed)
end

print(product(1, 2, 3, 4))
print(product(1, 2, 3, 4))
print(mix(1, 2, 3, 4))
print(mix(1, 2, 3, 4))
return hash, blend
