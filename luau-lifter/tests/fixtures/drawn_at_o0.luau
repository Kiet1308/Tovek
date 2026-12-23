-- What scripts/grammar_fuzz.py found, without optimizations: `if true then cell
-- else cell` is read before the call that stores in `cell`, `cell` alone behind it.
-- luau-compile --binary -O0 -g0
local cell = 1
local function step()
	cell += 1
	return cell
end
print((if true then cell else cell) + step(), (if true then cell else nil))
