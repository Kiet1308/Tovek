-- Compiled with `luau-compile --binary --fflags=false -O1 -g1` 0.736; `scripts/roblox_opcodes.py`
-- then made register_of_a_dead_local_roblox.luaubc of it. The stock
-- compiler stores into `services` twice here. Roblox's compiler makes the
-- same instructions for three locals of the source, the second and third in
-- the register the first no longer needs.
local services = game:GetService("ReplicatedStorage")
local Flags = require(services.ClientDB.Flags)
local Sift = require(services.SharedPackages.Sift)
services = setmetatable({}, { __mode = "k" })
local function record(key, value)
	services[key] = value
	return key
end
local pointer = script.Parent:FindFirstChild("SetPointer")
if pointer then
	pointer:FireServer(record(Flags, Sift))
end
pointer = script.Parent:FindFirstChild("SetLook")
if pointer then
	pointer:FireServer(record(Sift, Flags))
end
local total = Sift.count(Flags)
print(total)
total = Sift.count(Sift)
print(total)
return record
