local function f(dirs, board, sq)
	for _, dir in dirs do
		local current = sq
		while true do
			local nx = current + dir
			if nx > 64 then break end
			local piece = board[nx]
			if piece ~= 0 then
				repeat if piece == 3 then return true end until not D
				break
			end
			current = nx
		end
	end
	return false
end
return f