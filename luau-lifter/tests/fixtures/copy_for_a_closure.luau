-- `wait` is copied into the loop, where its function takes `value` itself.
-- No code makes the function around it, so no call of `wait` comes back.
-- luau-compile --binary -O2 -g0
if nil then print(function(count)
	local function wait(_, _, item)
		local thread = coroutine.wrap(function()
			print(coroutine.yield(item))
		end)
	end
	local value = nil
	repeat
		value, a = value or value, nil
		b, c = wait(Object, {}, value), nil
	until count >= 3
end) end
