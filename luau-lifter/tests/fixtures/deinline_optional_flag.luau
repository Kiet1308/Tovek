local function checkArgs(argName, argType, argValue, optional)
	if (argValue == nil and optional) or (type(argValue) == argType) then return end
	error(`Expected {argName} {argType} {type(argValue)}`, 3)
end
local M = {}
function M.f(t, n)
	checkArgs("t", "table", t)
	checkArgs("n", "number", n, true)
	return #t + (n or 0)
end
function M.g(t)
	checkArgs("t", "table", t)
	return t[1]
end
return M
