--!strict
-- A library with small functions that `-O2` copies to where they are called. The
-- copies record variables too, in the registers of those around them.
local Ramp = {}

local function unit(vector: Vector3): Vector3
	return vector / vector.Magnitude
end

local function lowest(list: { Vector3 }): Vector3
	local last = list[#list]
	print("lowest of", #list)
	return last
end

function Ramp.slide(offset: Vector3, crate: BasePart)
	local along = unit(offset)
	local gap = crate.Position - offset
	local toward = unit(gap)
	crate.Position += along * gap.Magnitude + toward
end

function Ramp.settle(corners: { Vector3 }, crate: BasePart)
	local floor = lowest(corners)
	crate.Position = floor + Vector3.yAxis * crate.Size.Y
	return floor
end

function Ramp.walk(crates: { [number]: any })
	local places = {}
	for place in crates do
		table.insert(places, place)
	end
	table.sort(places)
	-- On one line nothing tells `lorry`, which gets the register, from `places`.
	local first = places[1] local lorry = crates[first]
	while lorry do
		print(lorry.Name)
		lorry = lorry.Next
	end
end

return Ramp
