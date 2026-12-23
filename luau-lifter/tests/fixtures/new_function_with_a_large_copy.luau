local selected = nil
local function read(a)
	local n = 0
	n = n + a * 2 - a / 3 + a % 5
	n = n * a + a ^ 2 - a // 3
	n = n - a * 7 + a / 9 - a % 4
	n = n * 3 + a * a - a * n + n / 5 - a
	n = n + a * a * a - n * n + a / n - n % 3
	return selected and selected.id or n
end
local function nested()
	return function(a)
		local n = 0
		n = n + a * 2 - a / 3 + a % 5
		n = n * a + a ^ 2 - a // 3
		n = n - a * 7 + a / 9 - a % 4
		n = n * 3 + a * a - a * n + n / 5 - a
		n = n + a * a * a - n * n + a / n - n % 3
		return selected and selected.id or n
	end
end
local function set(v) selected = v end
local a, b = nested(), nested()
set({ id = "x" })
print(a == b, read(3), a(4), b(5))
