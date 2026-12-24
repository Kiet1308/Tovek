-- Compiled with type information, which native code has by itself: -g0 with -O2,
-- -g1 with -O1.
type Shape = { size: vector, name: string, weight: number }

local total: number = load("total")
local label = "none"

local function measure(shape: Shape, at: vector, list, key)
	-- What the source said, of what nothing else tells.
	local size: vector = shape.size
	local first: number = list[1]
	local found: string? = find(list, key)
	local best: number?
	for _, entry in list do
		if entry.weight > first then best = entry.weight end
	end
	-- What the compiler works out by itself: this is no vector.
	local far = (at - size).Magnitude
	-- And what is plain to see.
	local half = math.floor(first / 2)
	local count: number = 0
	total += half
	count += first
	report(size, found, best, far, half, count, count)
	return total, label
end

local function named(list: { string })
	local kept: string = list[1]
	report(kept, kept)
	local other: number = list.other
	report(other, other)
	return function() return kept end
end

-- Luau copies the first one where it is called.
local function pulse()
	return state.pulse
end

local function beats()
	local beat: number = pulse()
	report(beat, beat)
end

return measure, named, pulse, beats
