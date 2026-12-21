-- Inside `if value == "a"` the value is known. That decides a test for the
-- same value, for its truth and for nil; it is no reason to print the literal
-- where the variable stood.
local function known(value, other)
	if value == "a" then
		if value == "b" then
			report(other)
		end
		if value == "a" then
			report("same")
		end
		if check(value) then
			report(value < other)
		end
		if value then
			report("set")
		end
	end
	if value == nil then
		if value ~= nil then
			report("never")
		end
		report("nil")
	end
end

-- The `elseif` repeats the test around it: it is the `else`, and what stood
-- after it never runs.
local function chosen(source, key, list)
	if source == "attribute" then
		local unset
		if key == "x" then
			unset = false
		elseif source == "attribute" then
			local first = list[key]
			unset = shaped(first, first)
		else
			unset = list.other
		end
		report(unset)
	end
end
return known, chosen
