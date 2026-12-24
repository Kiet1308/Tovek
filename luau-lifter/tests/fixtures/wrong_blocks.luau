local function turns(f)
	repeat
		local last = f(2)
		local kept = f()
		if kept then
			f(1)
		end
		f(kept)
	until f(3) or last
end

return turns
