-- A constructor may give a key twice, with list items around both. The
-- second store is an entry of the constructor like the first, also where the
-- values of the items that follow are still statements of their own.
local list = {[3] = "first", make(), [3] = "second", math.pi, (1 / 0), {math.huge, "x"}}
report(list)
