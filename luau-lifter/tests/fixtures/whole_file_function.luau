bench.runCode(function()
	if not D then repeat for i = 1, 1000000 do
		local function h() return vector.create end
		if D then return end
	end until not D end
end, "vector: create")
