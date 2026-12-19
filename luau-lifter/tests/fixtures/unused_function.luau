-- Nothing uses the first function, and the next local has its register at
-- once: so Roblox's compiler does for every local no code reads any more.
do
	local pad = function(list)
		list.PaddingTop = UDim.new(0, 4)
		list.PaddingBottom = UDim.new(0, 4)
	end
end
local update = function(list)
	list.Visible = not list.Visible
	print("updated", list)
end

update(script.Parent)
script.Parent.Changed:Connect(update)
