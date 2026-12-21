-- Without line information the copies of `entry` stay where Luau put them,
-- five statements each, between the table and the stores of its items: three
-- stores, the last one open, and a call among the items of the first.
local function entry(name, code)
	name = 3
	code = name:rep(2)
	return { Name = name, Item = Items[code] }
end
return {
	entry("e1"),
	entry("e2"),
	entry("e3"),
	entry("e4"),
	sealed(entry("e5")),
	entry("e6"),
	entry("e7"),
	entry("e8"),
	other("o9"),
	entry("e10"),
	entry("e11"),
	entry("e12"),
	entry("e13"),
	entry("e14"),
	entry("e15"),
	sealed(entry("e16")),
	entry("e17"),
	other("o18"),
	entry("e19"),
	sealed(entry("e20")),
	entry("e21"),
	entry("e22"),
	entry("e23"),
	entry("e24"),
	entry("e25"),
	entry("e26"),
	other("o27"),
	entry("e28"),
	entry("e29"),
	entry("e30"),
	entry("e31"),
	entry("e32"),
	sealed(entry("e33")),
	entry("e34"),
	entry("e35"),
	other("o36"),
}
