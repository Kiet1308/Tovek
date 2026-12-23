local function step()
	advance("a")
end
local again
step()
show = function()
	print(again)
end
again = function()
	step()
end
step()
