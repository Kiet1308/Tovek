--!native
local function indent(char: string, size: number, depth: number): string
	return string.rep(char, size * depth)
end

local function line(state, write)
	local pretty = state.pretty
	local before = pretty and "\n" .. indent(state.char, state.size, state.depth) or ""
	write(before)
	local width: number = state.size
	write(indent(state.char, width, state.depth), width)
end

return line
