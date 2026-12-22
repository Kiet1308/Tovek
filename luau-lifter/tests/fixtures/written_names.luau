-- What only full debug information tells. Compiled with
-- `luau-compile --binary -O1 -g2`.
local LIMIT = 50
local URL = "http://example.com"
local SMALL = 1
local TWICE, AGAIN = 77, 77
local math = { pi = 3 }

local function read(list)
	local found = false
	for i = 1, #list do
		if list[i] == URL then
			found = true
		end
	end
	return found, LIMIT, SMALL, list["http://example.com"], TWICE, AGAIN
end

return read, math.pi, 3.141592653589793
