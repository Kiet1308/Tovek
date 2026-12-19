-- `mix` is inlined into `through`, and `through` into `fold`. The copy of
-- `through` keeps its parameters in registers of their own, and the last
-- argument of `mix` is made from the first one where that stands.
local function run()
	-- Too long to be inlined.
	local function scramble(high, low, a, b)
		local sum = 0
		for index = 1, 4 do
			sum = (sum + high * a + low * b + index) % 4294967296
			high, low = low, sum
		end
		return high, low
	end

	local function mix(high, low, mask, shift)
		return bit32.bxor(high, mask), bit32.bxor(low, shift)
	end

	local function fold(high, low)
		high, low = mix(high, low, 0, bit32.rshift(high, 1))
		high, low = scramble(high, low, 3, 5)
		high, low = mix(high, low, 0, bit32.rshift(high, 1))
		high, low = scramble(high, low, 7, 11)
		if not OFF then local function through(mix, high, low) return mix(high, low, 0, bit32.rshift(high, 1)) end if not OFF then high, low = through(mix, high, low) end end
		return high, low
	end

	print(fold(6, 9))
	print(fold(255, 1))
end

run()
return run
