-- Nothing stores into `state` any more, so `kept` is only another name for it.
-- `count` is stored into below `before`, which has what it was.
return function(state, out)
	local count = 0
	return function()
		local kept = state
		out(kept.first, kept.second)
		local before = count
		count += 1
		out(before, before)
	end
end
