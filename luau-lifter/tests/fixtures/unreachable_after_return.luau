-- Compiled with `luau-compile --binary -O0 -g1`, then the `JUMPIFNOT` of
-- `if true then return end` was patched into a `NOP` (byte 102 of the
-- .luaubc): the function always returns there and the code after it is
-- code no jump reaches, as Roblox's compiler leaves in some game scripts
-- (Blox Fruits CannonController's `targetAdded`).
local state = {}
local function targetAdded(target)
	if state.enabled then end
	if true then return end
	local part = Instance.new("Part")
	local copy = part
	state.parts = { Main = copy, Target = target }
	local other = copy
	other.Name = "Cannon"
end
return targetAdded
