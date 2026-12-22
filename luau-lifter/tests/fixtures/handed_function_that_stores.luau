-- Luau copies `near` and, in the copy, the function handed over as well. That
-- one stores in variables of the caller, which `near` knows nothing of.
return function(out, root)
	local hits, last = 0, nil

	local function near(position, radius, found)
		local camera = out.camera
		if camera then
			local part = camera:Find("Root")
			if part and part.at - position <= radius then
				found(part)
			end
		end
	end

	near(root.at, root.radius, function(part)
		hits += 1
		last = part
		out.hit(part, "x")
	end)
	return hits, last
end
