local up, w = ...

-- The arm goes on behind the test above it: no `else`.
local function leaves_inside(a, b)
	if not a then
		local ok = up(b)
		w(ok)
		if not ok then
			w(a)
			return
		end
	end
	w(b)
end

-- A variable that was there before is tested, not handed on.
local function tested_before(max, min)
	if not max and min then
		max = min
		min = 1
	end
	return up(max, min)
end

-- `ok` holds its first value where the test skips the arm.
local function declared_above(n)
	local ok = true
	if n == "a" then
		ok = up.x == "b"
	end
	return w(ok), ok
end

local function joined_before(a, b)
	local x
	if a then
		x = up(a)
		w(x)
	else
		x = up(b)
		w(b)
	end
	if x then
		x = w(b)
	end
	return x, up
end

-- A jump gets to the jump back without the test.
local function skipped_test(t)
	while true do
		local v = up(t)
		if v == 1 then
			w(v)
			continue
		end
		if v == 2 then
			w(t)
		else
			if w(v, t) then
				break
			end
		end
	end
	return t
end

local function until_reached_by_continue(t)
	local i = 0
	repeat
		if up(i) then
			if w(i) then
				continue
			end
			i += 1
		end
		i += 2
	until t.n < i
	return i
end

local function loops_that_begin_together(t)
	while true do
		while t.a do
			up(t)
		end
		if t.b then
			break
		end
	end
	return t
end

local function goes_round_never(t)
	local i = 1
	while i <= #t do
		return w(t[i])
	end
	return up()
end

local function breaks_behind_a_choice(list)
	local best
	for _, v in list do
		if v.n < 4 then
			best = if up(v) then v else nil
			break
		end
		w(v)
	end
	w(best)
	return best
end

local function rest_of_a_choice(a, b, t)
	return a and t.x or b and (t.k == "k" and "yes" or t.m == "m" and "no") or t.z
end

local function table_that_holds_a_choice(a, b)
	return w(a and { n = b or 1, m = up(b) } or nil)
end

local function condition_of_a_choice(a, b)
	if up and (a or 1) > (b or 2) then
		w(a)
	else
		up(b)
	end
end

local function choice_on_several_lines(a, b)
	if a then
		local x
		if b then
			x = 1
		else
			x = 2
		end
		if x == a then
			w(a)
		end
	end
end

local function loop_condition(t)
	while (t.a or t.b) == 1 and not up(t) do
		w(t)
	end
end

local function stored_above_the_test(a, b)
	local x = up(a)
	if not x then
		x = w(b)
	end
	return x, up
end

-- One line each: nothing but the operations tells these.
local function used_between(a, b) local x = up(a) w(a) if not x then x = w(b) end return x, up end
local function tested_both_ways(a, b) local x = up(a) if x then x = up(b) if not x then w(a) x = w(b) end end w(b) return x end
local function stored_on_one_way(a, b) local x = b if a then x = up(a) if x then return w(a) end end return w(x) end
local function loaded_on_one_way(a, b) local x = b if a then x = true if b then return w(a) end end return w(x) end
local function read_in_the_arm(a, b) if a then local v = b.c if up(a) then w(v) end end return a, w end
local function read_behind_the_loop(a) local x while true do x = up(a) if not x then break end w(a) end return x, w end
local function not_or(a, b) if not a or b then w(a) end return a, w end
local function choice_below_a_boolean(a, b, c) return up(a and ((b or 1) == c and w(a))) end

local function out_of_loops_that_begin_together(t)
	while true do
		while up(t) do
			w(t)
		end
		break
	end
	w(t)
	return t
end

local function continue_behind_a_way_out(list, a)
	for _, v in list do
		if a then
			if up(v) then
				if w(v) then
					up(a)
				else
					w(a)
					continue
				end
			else
				up(a, v)
				continue
			end
		else
			w(a, v)
		end
		up(list)
	end
	return a
end

local function arms_behind_a_statement(a, b)
	local x
	if a then
		w(a)
		x = 1
	elseif b then
		x = 2
	else
		x = 3
	end
	return x, w
end

local function arm_before_a_return(a, b)
	local r
	if a then
		r = up(a)
		w(r)
	else
		r = up(b)
		w(b)
	end
	return r
end

local function chain_with_an_empty_arm(a)
	if a == 1 then
		up(a)
	elseif a == 2 then
		-- nothing
	elseif a == 3 then
		w(a)
	end
	return a, up
end

local function both_ways(a)
	if up(a) == w then
	end
	return a, w
end

return {
	leaves_inside, tested_before, declared_above, joined_before, skipped_test, until_reached_by_continue,
	loops_that_begin_together, goes_round_never, breaks_behind_a_choice, rest_of_a_choice,
	table_that_holds_a_choice, condition_of_a_choice, choice_on_several_lines, loop_condition,
	stored_above_the_test, used_between, tested_both_ways, stored_on_one_way, loaded_on_one_way, read_in_the_arm,
	read_behind_the_loop, not_or, choice_below_a_boolean, out_of_loops_that_begin_together, continue_behind_a_way_out,
	arms_behind_a_statement,
	arm_before_a_return, chain_with_an_empty_arm, both_ways,
}
