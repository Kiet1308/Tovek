-- Tables whose size Luau does not guess, because of the type beside them. Compiled
-- with `--binary -O1 -g1`.
local Window = {} :: any
Window.__index = Window

function Window.Show(self)
	self.visible = true
end

function Window.New()
	return setmetatable({}, Window)
end

function Window.Open(self)
	self:Show()
end

-- With room for five from the start `pairs` would go another way.
local Store = {} :: any

function Store.Kind() end
function Store.Save() end
function Store.Init() end
function Store.Get() end
function Store.Remove() end

-- Who is called in between may look at it.
local Early = {} :: any

function Early.Show()
	for name in Early do
		print(name)
	end
end

Early.New = 1
report(Early.Show)
Early.Open = 2

return Window, Store, Early
