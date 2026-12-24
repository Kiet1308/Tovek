local arms = {}

function arms.parameter(p, q)
	if p then
		if q() then
			print(p)
		else
			return p
		end
	end
end

function arms.constant(p, q)
	if p then
		if q() then
			print(p)
		else
			return 5
		end
	end
end

function arms.other(p, q, r)
	if p then
		if q() then
			print(p)
		else
			return r
		end
	end
end

function arms.statement(p, q, r)
	if p then
		if q() then
			print(p)
		else
			print(r)
			return r
		end
	end
end

function arms.field(p, q)
	if p.x then
		if q() then
			print(p)
		else
			return p
		end
	end
end

function arms.early(p, q, r)
	if p then
		if q() then
			print(p)
			return
		end
		return r
	end
end

function arms.warning(p, q)
	if p then
		if q() then
			print(p)
		else
			warn(1)
			return p
		end
	end
end

function arms.outermost(p, q)
	if q() then
		print(p)
	else
		return p
	end
end

function arms.chain(p, q, r)
	if p then
		if q() then
			print(p)
		elseif r() then
			print(q)
		else
			return p
		end
	end
end

function arms.between(p, q, r, s)
	if p then
		if q then
			if r() then
				print(p)
			else
				return s
			end
		end
	else
		print(s)
	end
end

function arms.both(p, q, r)
	if p then
		if q() then
			print(p)
			return
		end
	else
		return
	end
	return r
end

function arms.shared(p, q, r)
	if p then
		print(p)
		if q() then
			print(q)
		else
			return
		end
		return r
	end
end

return arms
