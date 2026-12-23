-- What drawn programs showed, without optimizations: `if ready then cell
-- else cell` is read before the call that stores in `cell`, `cell` alone behind it.
-- luau-compile --binary -O0 -g0
local cell = 1
local function step()
	cell += 1
	return cell
end
print((if ready then cell else cell) + step(), (if ready then cell else nil))
