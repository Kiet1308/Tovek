local M = {}
function M.write(p, v, wide)
	local x = p + 1
	if wide == 1 then v:writeX(x, p) else v:writeW(x, p) end
end
function M.leave(p, v, wide)
	if wide == 1 then v:writeX(p) return end
	v:writeW(p)
end
return M
