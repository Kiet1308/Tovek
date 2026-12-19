-- Calls come back in functions that call `pcall` as well, use a constant no
-- number or string is, hand functions to other calls, or end variables of
-- their own.
local module = {}

local function bump(counts, key)
	counts[key] = (counts[key] or 0) + 1
	counts.last = key
end

function module.guarded(counts, action)
	bump(counts, "tries")
	local ok, result = pcall(action, counts)
	if not ok then
		bump(counts, "failures")
	end
	return result
end

function module.offset(point, fallback)
	bump(point, "reads")
	return (fallback or vector.create(0, 1, 0)) * point.scale
end

function module.listen(events, jobs, name)
	local function update()
		jobs["Weekly" .. name]()
	end

	update()
	events.changed:connect(function()
		update()
	end)
	events.later(function()
		wait(1.5)
		if events.other then
			events.other.changed:connect(function()
				update()
			end)
		end
	end)
end

function module.counters(n, out)
	for i = 1, n do
		local count = i
		out[i] = function()
			count += 1
			return count
		end
		if i > 1 then
			count += 1
		end
		bump(out, "made")
	end
end

return module
