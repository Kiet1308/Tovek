-- The table is one with room for four names, and nothing in the constructor can follow
-- `make(2)`. Compiled with `--binary -O1 -g1`.
local entries = { [0] = 1, Name = 1, [1] = 1, make(2) }
entries.value = 1
local count = 0
while count < 1 do
	count += 1
	entries = 1
end
print(entries)
