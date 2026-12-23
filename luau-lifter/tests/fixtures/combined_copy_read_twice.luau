function run(total, kept)
	total *= 1
	local function keep()
		kept = total
	end
	local first = total
	show(total, first - first, keep)
end
