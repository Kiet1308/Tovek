-- Loops that are left from one inside, or by something that never comes back.
-- Compiled with `--binary -O1 -g0`; in `moved_loops_left_inside_all` the blocks lie in another
-- order.
local shapes = {}

-- Nothing leaves the outer loop but the `return` in the inner one.
function shapes.leaves_inner(list, ready, stop)
	for i = 1, 3 do
		while true do
			local last = nil
			while ready(last, i) do
				last = 1
				if stop then
					if list then
						return list
					end
					break
				end
			end
		end
	end
end

-- No turn of the `for` comes to its end, so it is no loop for the code.
function shapes.never_turns(count, first, second, ready)
	repeat
		for i = 1, count do
			if first then
				if second then
					report("second", i)
				elseif ready then
					break
				end
				for j = 1, count do
					report(j)
				end
				return
			end
		end
	until ready()
	for value in second do
		report(value)
	end
end

-- The arm that leaves uses what the closure has: it stands in the loop.
function shapes.shares(next, ready)
	while true do
		local value
		value = next()
		local function get()
			return value
		end
		if ready then
			for i = 1, 2 do
				report(i, get)
			end
			break
		end
	end
	report("done")
end

function shapes.breaks_at_once(count)
	for i = 1, count do
		break
	end
end

function shapes.breaks_in_an_arm(flag)
	if flag then
		for i = 1, 4 do
			break
		end
	else
	end
end

function shapes.shares_with_until(ready)
	repeat
		local value
		pcall(function()
			report(value)
		end)
		value = 1
	until ready()
	report("done")
end

function shapes.returns_behind_arms(self, list, first, second)
	while list do
		if first then
			report(first)
		elseif second or list.last then
			report(second)
			continue
		end
		return self
	end
end

function shapes.returns_in_until(ready, each)
	repeat
		local value = { {} }
		if each then
			each(function()
				report(value)
			end)
			value = {}
		elseif 5 then
			shapes.last = value()
			return
		end
	until ready
end

function shapes.returns_in_while(list, get)
	if list then
		while get do
			if list.first then
				report(list)
			elseif get then
				return (get())
			end
		end
	end
end

-- What the loop does not find runs behind it, and then the outer one is left.
function shapes.rest_of_an_arm(count, ready)
	while true do
		if count then
			if ready(1) then
				report("one", count)
			elseif count == 2 then
				count = 3
				continue
			end
			if count <= 4 then
				local turns = 0
				repeat
					turns += 1
					report(turns, count)
				until turns >= 4
			else
				report("large")
			end
			break
		end
		break
	end
	return ready(7)
end

function shapes.chooses(count, flag)
	return count, (flag and shapes or 5 or 0)
end

return shapes
