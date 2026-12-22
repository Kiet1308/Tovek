-- Each `last` and each `fresh` is in a register that held something else, whose
-- scope has ended: the counter of a loop, a variable closures shared.
local function counter(list, out)
	local sum = 0
	for i = 1, #list do
		out(i, i)
		sum += i
	end
	local all = {}
	local count = #list
	local last
	for j = 1, 2 do
		last = j * sum
		all[j] = last
		out(list.name, out(last, last))
	end
	out(count, count)
	return all
end

local function shared(out, list)
	do
		local total = out()
		local function add()
			total += 1
		end
		out(add, add)
	end
	local fresh = { list }
	out(list.name, out(fresh, fresh))
end
return counter, shared
