-- Luau runs the call that `read` returns right in the register of `state`: the
-- function is there while its arguments are made, and `reset` might store in it.
-- Built with `luau-compile --binary -O2 -g0 --fflags=false`.
local function read(key)
	return decode(fetch(key))
end

local ok, state = pcall(start)

do
	local function reset(value)
		state = value
	end
	listen(reset)
end

state = read("b")
print(ok, state)
