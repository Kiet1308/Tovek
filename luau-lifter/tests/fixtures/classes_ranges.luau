local seen = {}
do
	local function note(value)
		seen[value] = true
	end
	note("a")
	note("b")
end
local open class Empty end
seen[Empty] = "empty"
seen.Empty = Empty
do
	local function note(value)
		seen[value] = false
	end
	note("a")
	note("c")
end
local class Full extends seen.Empty end
print(seen.a, seen.b, seen[Empty], Full ~= nil)
