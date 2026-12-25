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

local function copied(f, a)
	repeat
		local kept = a.x or f(1)
		local x, y = a, kept
		f(2)
	until f(3)
end

local function stored(f, a)
	repeat
		a.x = a.y or f(1)
		f(2)
	until f(3)
end

return turns, copied, stored
