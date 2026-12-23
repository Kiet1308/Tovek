local total = start()
local first = total
local list = { next(), first, first }
listen(function(more)
	total += more
end)
print(#list)
