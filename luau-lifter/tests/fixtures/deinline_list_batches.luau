local Items = game.Items
local other = require(game.Other)
local function quick(name, code)
	if code == nil then
		code = name:gsub(" ", "")
	end
	return { Name = name, Item = Items[code] }
end
local function sealed(item)
	item.Sealed = true
	return item
end

return {
	quick("I1"),
	quick("I2"),
	quick("I3"),
	quick("I4"),
	sealed(quick("I5")),
	quick("I6"),
	quick("I7"),
	quick("I8"),
	other("O9"),
	quick("I10"),
	quick("I11"),
	quick("I12"),
	quick("I13"),
	quick("I14"),
	quick("I15"),
	sealed(quick("I16")),
	quick("I17"),
	other("O18"),
	quick("I19"),
	sealed(quick("I20")),
	quick("I21"),
	quick("I22"),
	quick("I23"),
	quick("I24"),
	quick("I25"),
	quick("I26"),
	other("O27"),
	quick("I28"),
	quick("I29"),
	quick("I30"),
	quick("I31"),
	quick("I32"),
	sealed(quick("I33")),
	quick("I34"),
	quick("I35"),
	other("O36"),
}
