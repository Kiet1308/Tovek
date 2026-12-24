-- The inner function takes `x`, but Luau wrote its value where it is read: `-0`, which
-- is not the `0` above it. Compiled with `--binary -O2 -g2`.
local a = 1
a = 2
local x = -0
print(pcall(function()
	return each(function(n)
		local b = a
		local y = 0
		print(n, y, b)
		return x
	end)
end))
