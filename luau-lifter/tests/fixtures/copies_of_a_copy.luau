-- `state` ends as what the shared `count` was then; `first` and `second` are
-- more names for that, though `count` goes on.
local function tally(state, call)
	local count = 0
	local function bump()
		count += 1
		return count
	end
	call(state, bump)
	state = count
	local first, second = state, state
	bump()
	call(first, second)
	call(second, count)
	return first, state
end

-- The same, but nobody knows what `count` starts with.
local function resume(state, call)
	local count = state.count
	local function bump()
		count += 1
		return count
	end
	call(state, bump)
	state = count
	local first, second = state, state
	bump()
	call(first, second)
	call(second, count)
	return first, state
end

return { tally = tally, resume = resume }
