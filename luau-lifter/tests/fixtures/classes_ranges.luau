local seen = {}
do
	local function note(value)
		seen[value] = true
	end
	note("a")
	note("b")
end
local class Empty end
seen[Empty] = "empty"
print(seen.a, seen.b, seen[Empty])
