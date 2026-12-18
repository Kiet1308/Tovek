local function energy(bodies, n)
	local e = 0
	local function pair(bi, bj, distance) return (bi.mass * bj.mass) / distance end
	for i = 1, n do
		local bi = bodies[i]
		local vel = bi.vel
		e += 0.5 * bi.mass * vector.dot(vel, vel)
		for j = i + 1, n do
			local bj = bodies[j]
			local distance = vector.magnitude(bi.pos - bj.pos)
			e -= pair(bi, bj, distance)
		end
	end
	return e
end
return energy
