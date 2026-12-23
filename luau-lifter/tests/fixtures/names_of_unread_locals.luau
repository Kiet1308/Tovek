-- `luau-compile` 0.751, -O1 -g2: no word stands between a local nothing reads
-- and the next one, so the range of its name is empty.
local Trove = require(script.Parent.Trove)
local Signal = require(script.Parent.Signal)
local margins = { left = 4, right = 8 }
local Page = {}

function Page.open(self, size)
	local before = self.size
	self.size = size
	self.trove = Trove.new()
end

return Page
