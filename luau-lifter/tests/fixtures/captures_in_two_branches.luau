-- Two closures take one variable, each in its own branch, and the variable
-- ends after both: what the second branch does to it reaches its closure.
local total = base()
if choose() then
	keep(function()
		return total
	end)
else
	local function bump(by)
		total += by
		return total
	end
	total -= 1
	bump(2)
	total -= 1
	report(total, bump(1))
end
