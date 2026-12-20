local function name(f)
	return debug.info(f, "n")
end
local assigned = function(a) end
local M = {}
print(M)
M.field = function(a) end
function M.named(a) end
local fields = { callback = function(a) end }
local again
again = function(n) return n and again() end
print(name(name), name(assigned), name(M.field), name(M.named), name(fields.callback), name(again))
