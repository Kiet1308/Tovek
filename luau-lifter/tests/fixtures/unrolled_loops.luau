local M = {}
function M.fill(g, sia, buy)
	for i = 1, 7 do
		buffer.writeu8(g, i, 0xFF)
	end
	for _ = 1, 3 do
		sia:used(buy, "press")
	end
	sia:done(); sia:done()
	return g
end
return M
