local function main0()
	for i = 1, 10 do
		emit(i)
	end
	local n4 = 0.5
	emit(function() return n4 end)
	if false then n4 = 2 end
end
