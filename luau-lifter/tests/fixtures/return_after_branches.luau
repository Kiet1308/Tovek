local function split(t, a)
	local x, y
	if a > 1 then
		local s = math.sqrt(a)
		x = s * t
		y = s + t
	elseif a == 1 then
		local u = t * 2
		x = u
		y = u + 1
	else
		local w = t - a
		x = w
		y = -w
	end
	return x, y
end

return split
